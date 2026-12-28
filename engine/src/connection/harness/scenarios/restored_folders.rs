//! Folders deleted in the service whose deletion the user refuses or takes back. Dropbox cannot
//! restore a folder: another one takes its place and receives the items deleted with it.
use super::{super::*, preferences::proposals};

const SERVICES: [Service; 3] = [Service::Google, Service::Dropbox, Service::OneDrive];

async fn answer(h: &Harness, requests: Vec<crate::DeletionRequest>, allow: bool) {
    let ids = requests.into_iter().map(|request| request.id).collect();
    let account = h.acct("a").account.id.clone();
    assert!(h
        .engine
        .answer_deletions(account, ids, allow)
        .await
        .unwrap());
}

fn tree() -> Seed {
    Seed::new()
        .remote_file("tree/a.txt", b"first")
        .remote_file("tree/nested/b.txt", b"second")
        .remote_file("kept.txt", b"kept")
}

/// Nothing of the tree was lost, sent again or duplicated.
fn assert_returned(h: &Harness, files: &[String; 2], uploads: usize) {
    for (path, content, id) in [
        ("tree/a.txt", b"first".as_slice(), &files[0]),
        ("tree/nested/b.txt", b"second".as_slice(), &files[1]),
    ] {
        assert_eq!(h.local("a").read(path), content);
        assert_eq!(&h.remote_id("a", path), id);
        assert_eq!(h.remote("a").read(id), content);
    }
    assert_eq!(h.requests("a", Endpoint::UploadChunk), uploads);
    let root = h.remote_root("a");
    assert_eq!(h.remote("a").children(&root).len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn declining_a_cloud_folder_deletion_brings_the_whole_tree_back_suite_regular() {
    for service in SERVICES {
        let mut h = Scenario::new("declined-cloud-folder")
            .service(service)
            .account("a", tree())
            .launch(Mode::Configured)
            .await;
        h.converge("a").await;
        let files = ["tree/a.txt", "tree/nested/b.txt"].map(|path| h.remote_id("a", path));
        let folder = h.remote_id("a", "tree");
        let uploads = h.requests("a", Endpoint::UploadChunk);
        h.remote("a").trash_marked(&folder);
        h.refresh("a").await;
        answer(&h, proposals(&h, "a", 2).await, false).await;
        h.converge("a").await;
        assert_returned(&h, &files, uploads);
        assert_eq!(
            h.remote_id("a", "tree") == folder,
            service != Service::Dropbox
        );

        // The tree is an ordinary one again, also for later changes and a new run.
        h.restart_engine().await;
        h.converge("a").await;
        assert!(proposals(&h, "a", 0).await.is_empty());
        assert_returned(&h, &files, uploads);
        h.local("a").write("tree/nested/new.txt", b"new");
        h.remote("a").modify(&files[0], b"changed there");
        h.converge("a").await;
        assert!(h.remote_has("a", "tree/nested/new.txt"));
        assert_eq!(h.local("a").read("tree/a.txt"), b"changed there");
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_deletion_accepted_beside_a_declined_one_still_applies_suite_regular() {
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::a_deletion_accepted_beside_a_declined_one_still_applies_suite_regular"
        ),
        async {
            for restart in [false, true] {
                let mut h = Scenario::new("mixed-cloud-folder")
                    .service(Service::Dropbox)
                    .account("a", tree())
                    .launch(Mode::Configured)
                    .await;
                h.converge("a").await;
                let kept = h.remote_id("a", "tree/a.txt");
                h.remote("a").trash_marked(&h.remote_id("a", "tree"));
                h.refresh("a").await;
                let (declined, _) = proposals(&h, "a", 2)
                    .await
                    .into_iter()
                    .partition(|request| request.path.ends_with("a.txt"));
                answer(&h, declined, false).await;
                h.wait_until("the declined file is back", |h| {
                    !h.remote("a").is_trashed(&kept)
                })
                .await;
                if restart {
                    h.restart_engine().await;
                    h.refresh("a").await;
                }
                // The folder of the other file is asked about once it is empty.
                for path in ["tree/nested/b.txt", "tree/nested"] {
                    let request = proposals(&h, "a", 1).await;
                    assert_eq!(request[0].path, std::path::Path::new(path));
                    answer(&h, request, true).await;
                    h.wait_until("the accepted deletion", |h| !h.local("a").exists(path))
                        .await;
                }
                h.converge("a").await;
                assert_eq!(h.local("a").read("tree/a.txt"), b"first");
                assert_eq!(h.remote_id("a", "tree/a.txt"), kept);
                assert!(!h.remote_has("a", "tree/nested"));
                h.finish().await;
            }
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn an_interrupted_folder_return_is_not_repeated_suite_regular() {
    for fault in [Fault::DropAfterApply, Fault::Drop] {
        let mut h = Scenario::new("lost-cloud-folder")
            .service(Service::Dropbox)
            .account("a", tree())
            .launch(Mode::Configured)
            .await;
        h.converge("a").await;
        let files = ["tree/a.txt", "tree/nested/b.txt"].map(|path| h.remote_id("a", path));
        let uploads = h.requests("a", Endpoint::UploadChunk);
        h.remote("a").trash_marked(&h.remote_id("a", "tree"));
        h.refresh("a").await;
        h.inject("a", Endpoint::Create, fault, Some(1));
        answer(&h, proposals(&h, "a", 2).await, false).await;
        h.wait_until("the interrupted request", |h| h.faults_hit("a") == 1)
            .await;
        h.converge("a").await;
        assert_returned(&h, &files, uploads);
        h.restart_engine().await;
        h.converge("a").await;
        assert_returned(&h, &files, uploads);
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_folder_put_back_after_its_deletion_returns_with_its_content_suite_regular() {
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::a_folder_put_back_after_its_deletion_returns_with_its_content_suite_regular"
        ),
        async {
            for service in SERVICES {
                let h = Scenario::new("returned-cloud-folder")
                    .service(service)
                    .account("a", tree())
                    .launch(Mode::TrashPropagation)
                    .await;
                h.converge("a").await;
                let files = ["tree/a.txt", "tree/nested/b.txt"].map(|path| h.remote_id("a", path));
                let uploads = h.requests("a", Endpoint::UploadChunk);
                let outside = h.directory.join("outside-tree");
                std::fs::rename(h.local("a").path("tree"), &outside).unwrap();
                h.converge("a").await;
                assert!(!h.remote_has("a", "tree"));
                std::fs::rename(&outside, h.local("a").path("tree")).unwrap();
                h.converge("a").await;
                assert_returned(&h, &files, uploads);
                h.finish().await;
            }
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn declining_a_cloud_folder_deletion_keeps_files_on_demand_suite_regular() {
    for service in SERVICES {
        let h = Scenario::new("declined-placeholders")
            .service(service)
            .account("a", tree())
            .launch(Mode::OnDemand)
            .await;
        h.converge("a").await;
        let mut request = h.acct("a").request();
        request.on_demand = true;
        h.configure("a", request, Default::default()).await.unwrap();
        h.converge("a").await;
        let id = h.remote_id("a", "tree/nested/b.txt");
        h.remote("a").trash_marked(&h.remote_id("a", "tree"));
        h.refresh("a").await;
        answer(&h, proposals(&h, "a", 2).await, false).await;
        h.converge("a").await;
        assert!(h.local("a").exists("tree/nested/b.txt.dsync"));
        assert_eq!(h.remote_id("a", "tree/nested/b.txt"), id);
        assert_eq!(h.requests("a", Endpoint::Download), 0);
        h.finish().await;
    }
}

/// A document has no content to compare, and its deletion alone gives it a later revision.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn declining_the_deletion_of_documents_brings_them_back_suite_regular() {
    const DROPBOX: &str = "application/vnd.drivesync.document";
    const GOOGLE: &str = "application/vnd.google-apps.document";
    for (service, mime, name, reference) in [
        (Service::Dropbox, DROPBOX, "notes.gdoc", "notes.dsgdoc"),
        (Service::Dropbox, DROPBOX, "model.papert", "model.dspapert"),
        (Service::Google, GOOGLE, "notes", "notes.dsgdoc"),
    ] {
        for on_demand in [false, true] {
            let inside = format!("tree/{name}");
            let mut h = Scenario::new("declined-documents")
                .service(service)
                .account(
                    "a",
                    Seed::new()
                        .remote_file("tree/a.txt", b"first")
                        .native_file(&inside, mime)
                        .native_file(name, mime),
                )
                .launch(if on_demand {
                    Mode::OnDemand
                } else {
                    Mode::Configured
                })
                .await;
            h.converge("a").await;
            let mut request = h.acct("a").request();
            request.on_demand = on_demand;
            h.configure("a", request, Default::default()).await.unwrap();
            h.converge("a").await;
            let paths = [inside.as_str(), name];
            let ids = paths.map(|path| h.remote_id("a", path));
            let references = [format!("tree/{reference}"), reference.to_owned()];
            let before = references.clone().map(|path| h.local("a").read(&path));
            h.remote("a").trash_marked(&h.remote_id("a", "tree"));
            h.remote("a").trash_marked(&ids[1]);
            h.refresh("a").await;
            answer(&h, proposals(&h, "a", 3).await, false).await;
            h.converge("a").await;
            assert_eq!(paths.map(|path| h.remote_id("a", path)), ids);
            h.restart_engine().await;
            h.converge("a").await;
            assert!(proposals(&h, "a", 0).await.is_empty());
            assert_eq!(paths.map(|path| h.remote_id("a", path)), ids);
            assert!(ids.iter().all(|id| !h.remote("a").is_trashed(id)));
            assert_eq!(references.map(|path| h.local("a").read(&path)), before);
            h.finish().await;
        }
    }
}

/// A reference opens nothing without its document, and the next connection of the account does
/// not know that the user refused the deletion.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn disconnecting_waits_for_refused_references_suite_regular() {
    for service in SERVICES {
        let mut h = Scenario::new("disconnect-while-returning")
            .service(service)
            .account("a", tree())
            .launch(Mode::OnDemand)
            .await;
        h.converge("a").await;
        let mut request = h.acct("a").request();
        request.on_demand = true;
        h.configure("a", request, Default::default()).await.unwrap();
        h.converge("a").await;
        let paths = ["tree/a.txt", "tree/nested/b.txt"];
        let ids = paths.map(|path| h.remote_id("a", path));
        let tree = h.remote_id("a", "tree");
        h.remote("a").trash_marked(&tree);
        h.refresh("a").await;
        answer(&h, proposals(&h, "a", 2).await, false).await;
        h.reconnect("a").await;
        assert!(ids.iter().all(|id| !h.remote("a").is_trashed(id)));
        h.start("a", Mode::OnDemand).await;
        h.converge("a").await;
        assert_eq!(paths.map(|path| h.remote_id("a", path)), ids);
        assert!(h.local("a").exists("tree/nested/b.txt.dsync"));
        h.finish().await;
    }
}

/// An unreachable service does not hold the account.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn disconnecting_gives_up_on_references_that_cannot_return_suite_extended() {
    let h = Scenario::new("disconnect-without-return")
        .service(Service::Dropbox)
        .account("a", tree())
        .launch(Mode::OnDemand)
        .await;
    h.converge("a").await;
    let mut request = h.acct("a").request();
    request.on_demand = true;
    h.configure("a", request, Default::default()).await.unwrap();
    h.converge("a").await;
    let tree = h.remote_id("a", "tree");
    h.remote("a").trash_marked(&tree);
    h.refresh("a").await;
    let requests = proposals(&h, "a", 2).await;
    h.set_unavailable("a", true);
    answer(&h, requests, false).await;
    let account = h.acct("a").account.id.clone();
    let removal = h.engine.disconnect_account(crate::RemoveAccountRequest {
        account_id: account,
    });
    tokio::time::timeout(std::time::Duration::from_secs(60), removal)
        .await
        .expect("the account leaves without its references")
        .unwrap();
}
