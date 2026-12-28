//! Items that DriveSync could not settle, compared again at the user's request.
use super::super::*;
use crate::{SynchronizationIssueKind, SynchronizationItem};

const SERVICES: [Service; 3] = [Service::Google, Service::Dropbox, Service::OneDrive];

fn failing(h: &Harness, kind: SynchronizationIssueKind) -> Option<SynchronizationItem> {
    h.view("a")?
        .root
        .as_ref()?
        .pending
        .iter()
        .find(|entry| entry.issue.kind == kind)
        .map(|entry| entry.item.clone())
}

async fn started(service: Service, seed: Seed) -> Harness {
    let h = Scenario::new("compare-again")
        .service(service)
        .account("a", seed)
        .launch(Mode::Configured)
        .await;
    h.converge("a").await;
    h
}

async fn refused(h: &Harness) -> SynchronizationItem {
    let kind = SynchronizationIssueKind::OperationFailed;
    h.wait_until("the change is refused", |h| failing(h, kind).is_some())
        .await;
    failing(h, kind).unwrap()
}

async fn compare(h: &Harness, mut item: SynchronizationItem) {
    item.local_path = item.local_path.map(|path| h.told_path("a", &path));
    let account = h.acct("a").account.id.clone();
    h.engine.compare_again(account, item).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn different_copies_become_a_conflict_suite_regular() {
    for service in SERVICES {
        let h = started(service, Seed::new().remote_file("a.txt", b"first")).await;
        h.inject("a", Endpoint::Download, Fault::Status(400), None);
        h.remote("a").modify(&h.remote_id("a", "a.txt"), b"second");
        let item = refused(&h).await;
        h.clear_faults();
        compare(&h, item).await;
        h.wait_until("the copies wait for a choice", |h| {
            h.unresolved_conflicts("a").len() == 1
        })
        .await;
        assert_eq!(h.local("a").read("a.txt"), b"first", "{service:?}");
        assert_eq!(h.remote("a").read(&h.remote_id("a", "a.txt")), b"second");
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn equal_copies_are_associated_without_a_transfer_suite_regular() {
    for service in SERVICES {
        let h = started(service, Seed::new().remote_file("a.txt", b"same")).await;
        let sent = h.api_mutations("a").len();
        let downloads = h.requests("a", Endpoint::Download);
        let item = SynchronizationItem {
            item_id: None,
            remote_id: None,
            local_path: Some("a.txt".into()),
            display_name: None,
        };
        compare(&h, item).await;
        h.converge("a").await;
        assert_eq!(h.api_mutations("a").len(), sent, "{service:?}");
        assert_eq!(h.requests("a", Endpoint::Download), downloads);
        h.finish().await;
    }
}

/// A folder that lost its records brings back what is missing on either side.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_folder_is_compared_with_its_contents_suite_regular() {
    for service in SERVICES {
        let seed = Seed::new()
            .remote_dir("dir")
            .remote_dir("dir/sub")
            .remote_file("dir/a.txt", b"a")
            .remote_file("dir/sub/b.txt", b"b")
            .remote_file("other.txt", b"other");
        let h = started(service, seed).await;
        let sent = h.api_mutations("a").len();
        compare(
            &h,
            SynchronizationItem {
                item_id: None,
                remote_id: None,
                local_path: Some("dir".into()),
                display_name: None,
            },
        )
        .await;
        h.converge("a").await;
        assert_eq!(h.api_mutations("a").len(), sent, "{service:?}");
        assert_eq!(h.local("a").read("dir/sub/b.txt"), b"b");
        // The account keeps working inside it.
        h.local("a").write("dir/sub/b.txt", b"changed");
        h.converge("a").await;
        assert_eq!(
            h.remote("a").read(&h.remote_id("a", "dir/sub/b.txt")),
            b"changed"
        );
        h.finish().await;
    }
}

/// A file kept in the cloud is a descriptor that names its record.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn an_on_demand_file_is_still_available_afterwards_suite_regular() {
    for service in SERVICES {
        let h = Scenario::new("compare-again-on-demand")
            .service(service)
            .account("a", Seed::new().remote_file("a.txt", b"content"))
            .launch(Mode::OnDemand)
            .await;
        h.converge("a").await;
        compare(
            &h,
            SynchronizationItem {
                item_id: None,
                remote_id: None,
                local_path: Some("a.txt.dsync".into()),
                display_name: None,
            },
        )
        .await;
        h.converge("a").await;
        let path = h.local("a").path("a.txt.dsync");
        let opened = h.engine.materialize_path(path).await.unwrap();
        assert_eq!(std::fs::read(opened).unwrap(), b"content", "{service:?}");
        h.converge("a").await;
        h.finish().await;
    }
}

/// What was deleted on one side only comes back, instead of being deleted on the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_copy_left_on_one_side_returns_to_the_other_suite_regular() {
    for service in SERVICES {
        let seed = Seed::new()
            .remote_dir("dir")
            .remote_file("dir/a.txt", b"a")
            .remote_file("b.txt", b"b");
        let h = started(service, seed).await;
        // The provider refuses the deletion for good.
        for endpoint in [Endpoint::Update, Endpoint::Other] {
            h.inject("a", endpoint, Fault::Status(400), None);
        }
        h.local("a").remove("b.txt");
        h.wait_until("the deletion is asked or refused", |h| {
            h.view_pending("a") > 0
        })
        .await;
        let pending = h.view("a").unwrap().root.as_ref().unwrap().pending[0].clone();
        h.clear_faults();
        compare(&h, pending.item).await;
        h.wait_until("the file returns", |h| h.local("a").exists("b.txt"))
            .await;
        h.converge("a").await;
        assert_eq!(h.local("a").read("b.txt"), b"b", "{service:?}");
        assert!(h.remote_has("a", "b.txt"));
        h.finish().await;
    }
}

/// Putting a notice aside ends the call for attention, never the truth about the account.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_notice_put_aside_returns_only_with_another_occurrence_suite_regular() {
    let kind = SynchronizationIssueKind::OperationFailed;
    let attention = |h: &Harness| h.view("a").unwrap().state.attention.clone();
    let h = started(Service::Google, Seed::new().remote_file("a.txt", b"first")).await;
    let account = h.acct("a").account.id.clone();
    h.inject("a", Endpoint::Download, Fault::Status(400), None);
    h.remote("a").modify(&h.remote_id("a", "a.txt"), b"second");
    let item = refused(&h).await;
    let dismiss = |item: SynchronizationItem| h.engine.dismiss_problem(account.clone(), item);
    assert!(dismiss(item.clone()).await.unwrap());
    h.wait_until("the notice leaves", |h| failing(h, kind).is_none())
        .await;
    assert!(!dismiss(item).await.unwrap());
    // Later rounds bring nothing back, and the account does not claim to be synchronized.
    h.engine.retry_verification(account.clone()).await.unwrap();
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(failing(&h, kind).is_none());
    assert_eq!(attention(&h).failures, 0);
    assert!(!h.converged("a"));

    h.clear_faults();
    h.engine.retry_verification(account.clone()).await.unwrap();
    h.converge("a").await;
    assert_eq!(h.local("a").read("a.txt"), b"second");
    h.inject("a", Endpoint::Download, Fault::Status(400), None);
    h.remote("a").modify(&h.remote_id("a", "a.txt"), b"third");
    refused(&h).await;
    assert_eq!(attention(&h).failures, 1);
    h.finish().await;
}
