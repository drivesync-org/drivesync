//! One account opening, draining or leaving never makes another account wait.
use super::super::*;
use crate::{EngineErrorKind, RemoveAccountRequest, SynchronizationErrorKind};

/// Far above what an idle account needs to answer, and far below the scenario's deadline.
const PROMPT: Duration = Duration::from_secs(10);
/// Long enough for a task that does not wait to finish.
const BRIEF: Duration = Duration::from_millis(300);

/// Two accounts on demand and a third one that never started.
async fn accounts(name: &'static str) -> Harness {
    let mut h = Scenario::new(name)
        .account("a", Seed::new().remote_file("a.txt", b"content of a"))
        .account(
            "b",
            Seed::new()
                .remote_file("b-1.txt", b"first")
                .remote_file("b-2.txt", b"second"),
        )
        .account("c", Seed::new())
        .prepare()
        .await;
    h.start("a", Mode::OnDemand).await;
    h.start("b", Mode::OnDemand).await;
    h.converge("a").await;
    h.converge("b").await;
    h
}

fn descriptor(h: &Harness, label: &str, name: &str) -> std::path::PathBuf {
    h.acct(label).local.root.join(format!("{name}.dsync"))
}

/// Everything a file manager or the application asks about the account.
async fn assert_answers(h: &Harness, label: &str, name: &str, content: &[u8]) {
    let account = h.acct(label).account.id.clone();
    let path = descriptor(h, label, name);
    tokio::time::timeout(PROMPT, async {
        assert!(h
            .engine
            .item_synchronization_states(account.clone())
            .await
            .unwrap()
            .is_some());
        h.engine
            .synchronization_status(account.clone())
            .await
            .unwrap();
        h.engine
            .monitor_synchronization(account.clone())
            .current()
            .await
            .unwrap();
        h.engine.list_conflicts(account.clone()).await.unwrap();
        h.engine.pending_deletions(account.clone()).await.unwrap();
        h.engine.set_on_demand(account.clone(), true).await.unwrap();
        let opened = h.engine.materialize_path(path).await.unwrap();
        assert_eq!(std::fs::read(opened).unwrap(), content);
    })
    .await
    .unwrap_or_else(|_| h.fail(&format!("{label} waited for another account")));
}

/// Neither the same folder nor one inside it can start while its account changes.
async fn assert_root_is_taken(h: &Harness, owner: &str, other: &str) {
    let root = h.acct(owner).local.root.clone();
    let inside = root.join("inside");
    std::fs::create_dir_all(&inside).unwrap();
    for local_root in [root, inside.clone()] {
        let mut request = h.acct(other).request();
        request.local_root = local_root;
        let refused = tokio::time::timeout(PROMPT, h.engine.start_synchronization(request))
            .await
            .unwrap_or_else(|_| h.fail("an overlapping root waited instead of being refused"));
        assert_eq!(
            refused.unwrap_err().kind,
            EngineErrorKind::Synchronization(SynchronizationErrorKind::RootInUse)
        );
    }
    std::fs::remove_dir(inside).unwrap();
}

/// Leaves one download of the account in flight, which any stop has to wait for.
async fn hold_download(h: &Harness) -> (Arc<Gate>, tokio::task::JoinHandle<()>) {
    let gate = Gate::new();
    h.inject("a", Endpoint::Download, Fault::Hold(gate.clone()), None);
    let engine = h.engine.clone();
    let path = descriptor(h, "a", "a.txt");
    let demand = tokio::spawn(async move {
        // The stop decides whether the caller still sees the result.
        let _ = engine.materialize_path(path).await;
    });
    h.wait_gate(&gate).await;
    (gate, demand)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_draining_account_keeps_its_root_and_delays_only_itself_suite_regular() {
    if only_for_a_single_folder() {
        return;
    }
    let mut h = accounts("accounts-draining").await;
    let a = h.acct("a").account.id.clone();
    let (gate, demand) = hold_download(&h).await;
    let engine = h.engine.clone();
    let account = a.clone();
    let stop = tokio::spawn(async move { engine.stop_synchronization(account).await });
    // The same account waits for its own transition, so its start cannot meet the old session.
    let engine = h.engine.clone();
    let mut request = h.acct("a").request();
    request.on_demand = true;
    tokio::time::sleep(BRIEF).await;
    let restart = tokio::spawn(async move { engine.start_synchronization(request).await });
    tokio::time::sleep(BRIEF).await;

    assert_answers(&h, "b", "b-1.txt", b"first").await;
    assert_root_is_taken(&h, "a", "c").await;
    h.stop("b").await;
    h.start("b", Mode::OnDemand).await;
    assert_answers(&h, "b", "b-2.txt", b"second").await;
    assert!(!stop.is_finished() && !restart.is_finished());

    gate.release();
    stop.await.unwrap().unwrap();
    restart.await.unwrap().unwrap();
    demand.await.unwrap();
    assert!(!h.engine.inner.synchronizations.lock().await[&a]
        .orchestrator
        .stopping());
    h.converge("a").await;
    h.converge("b").await;
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn an_opening_account_reserves_its_root_and_delays_only_itself_suite_regular() {
    if only_for_a_single_folder() {
        return;
    }
    let h = accounts("accounts-opening").await;
    let a = h.acct("a").account.id.clone();
    h.stop("a").await;
    // Opening needs the account's lease; a credential change that holds it stands for any
    // slow opening.
    let lease = h.engine.inner.ownership.account(&a).gate.clone();
    let lease = lease.write_owned().await;
    let engine = h.engine.clone();
    let mut request = h.acct("a").request();
    request.on_demand = true;
    let start = tokio::spawn(async move { engine.start_synchronization(request).await });
    h.wait_until("the account to reserve its root", |h| {
        h.engine
            .inner
            .opening_roots
            .lock()
            .unwrap()
            .contains_key(&a)
    })
    .await;

    assert_answers(&h, "b", "b-1.txt", b"first").await;
    assert_root_is_taken(&h, "a", "c").await;
    // A file of the opening account waits for it instead of being refused.
    let engine = h.engine.clone();
    let path = descriptor(&h, "a", "a.txt");
    let open = tokio::spawn(async move { engine.materialize_path(path).await });
    tokio::time::sleep(BRIEF).await;
    assert!(!start.is_finished() && !open.is_finished());

    drop(lease);
    start.await.unwrap().unwrap();
    let opened = open.await.unwrap().unwrap();
    assert_eq!(std::fs::read(opened).unwrap(), b"content of a");
    assert!(h.engine.inner.opening_roots.lock().unwrap().is_empty());
    h.converge("a").await;
    h.converge("b").await;
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_leaving_account_delays_only_itself_and_frees_its_root_suite_regular() {
    if only_for_a_single_folder() {
        return;
    }
    let h = accounts("accounts-leaving").await;
    let a = h.acct("a").account.id.clone();
    let (gate, demand) = hold_download(&h).await;
    let engine = h.engine.clone();
    let account_id = a.clone();
    let leave = tokio::spawn(async move {
        engine
            .disconnect_account(RemoveAccountRequest { account_id })
            .await
    });
    tokio::time::sleep(BRIEF).await;
    let engine = h.engine.clone();
    let request = h.acct("a").request();
    let restart = tokio::spawn(async move { engine.start_synchronization(request).await });
    tokio::time::sleep(BRIEF).await;

    assert_answers(&h, "b", "b-1.txt", b"first").await;
    assert_root_is_taken(&h, "a", "c").await;
    assert!(!leave.is_finished() && !restart.is_finished());

    gate.release();
    assert!(leave.await.unwrap().unwrap().removed);
    demand.await.unwrap();
    // The start that waited finds no account, and leaves nothing holding the folder.
    restart.await.unwrap().unwrap_err();
    assert!(h.engine.inner.opening_roots.lock().unwrap().is_empty());
    assert!(!h
        .engine
        .inner
        .synchronizations
        .lock()
        .await
        .contains_key(&a));
    let empty = h.acct("a").local.root.join("inside");
    std::fs::create_dir(&empty).unwrap();
    let mut request = h.acct("c").request();
    request.local_root = empty;
    h.engine.start_synchronization(request).await.unwrap();
    h.engine
        .stop_synchronization(h.acct("c").account.id.clone())
        .await
        .unwrap();
    h.converge("b").await;
    h.finish().await;
}
