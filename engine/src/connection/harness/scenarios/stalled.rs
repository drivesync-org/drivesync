//! Verifications that stop advancing without any error.
use super::super::*;
use crate::{VERIFICATION_REPEATED, VERIFICATION_UNFINISHED};

/// Far shorter than the real limit, still several times the longest silence of these accounts.
const LIMIT: Duration = Duration::from_secs(4);
/// Long enough for an automatic reading and for the notice that would follow it.
const TWICE: Duration = Duration::from_secs(12);

async fn orchestrator(h: &Harness) -> Arc<crate::orchestrator::OrchestratorHandle> {
    let sessions = h.engine.inner.synchronizations.lock().await;
    sessions[&h.acct("a").account.id].orchestrator.clone()
}

async fn shorten(h: &Harness) -> Arc<crate::orchestrator::OrchestratorHandle> {
    let orchestrator = orchestrator(h).await;
    orchestrator.set_stall_limit(LIMIT);
    orchestrator
}

/// Details published with `code`.
fn published(h: &Harness, code: &str) -> Vec<String> {
    h.engine
        .synchronization_failure_details(&h.acct("a").account.id)
        .into_iter()
        .filter(|failure| failure.code == code)
        .map(|failure| failure.message)
        .collect()
}

fn stalled(h: &Harness) -> bool {
    h.view("a")
        .and_then(|view| view.root.clone())
        .is_some_and(|root| root.state.attention.stalled)
}

fn assert_never_stopped(h: &Harness) {
    assert_eq!(published(h, VERIFICATION_REPEATED), [""; 0]);
    assert_eq!(published(h, VERIFICATION_UNFINISHED), [""; 0]);
    assert!(!stalled(h));
}

fn seed() -> Seed {
    Seed::new()
        .remote_file("remote.txt", b"remote content")
        .local_file("local.txt", b"local content")
}

/// The evidence stops being current and nobody asks for new one: without the watch the
/// account would keep verifying until some unrelated event.
async fn reads_again_and_finishes(service: Service) {
    let h = Scenario::new("stalled-recovers")
        .service(service)
        .account("a", seed())
        .launch(Mode::TrashPropagation)
        .await;
    h.converge("a").await;
    let sent = h.sim.mutations(&h.acct("a").subject);
    let orchestrator = shorten(&h).await;
    orchestrator.outdate_readings();
    h.wait_until("the verification is started again", |h| {
        !published(h, VERIFICATION_REPEATED).is_empty()
    })
    .await;
    h.wait_until("the verification finishes by itself", |h| h.converged("a"))
        .await;
    tokio::time::sleep(LIMIT * 2).await;
    // Recorded once, resolved without the user and without any effect.
    assert_eq!(published(&h, VERIFICATION_REPEATED).len(), 1);
    assert_eq!(published(&h, VERIFICATION_UNFINISHED), [""; 0]);
    assert!(!stalled(&h));
    assert_eq!(h.sim.mutations(&h.acct("a").subject), sent);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_stopped_google_verification_finishes_by_itself_suite_regular() {
    reads_again_and_finishes(Service::Google).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_stopped_dropbox_verification_finishes_by_itself_suite_regular() {
    reads_again_and_finishes(Service::Dropbox).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_stopped_onedrive_verification_finishes_by_itself_suite_regular() {
    reads_again_and_finishes(Service::OneDrive).await;
}

/// Every reading is outdated as soon as it is made, so reading again cannot help.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_verification_that_stops_again_waits_for_the_user_suite_regular() {
    let h = Scenario::new("stalled-unfinished")
        .account("a", seed())
        .launch(Mode::TrashPropagation)
        .await;
    h.converge("a").await;
    let sent = h.sim.mutations(&h.acct("a").subject);
    let files = h.local("a").tree();
    let orchestrator = shorten(&h).await;
    let outdating = tokio::spawn({
        let orchestrator = orchestrator.clone();
        async move {
            loop {
                orchestrator.outdate_readings();
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    });
    h.wait_until("the unfinished verification is published", stalled)
        .await;
    assert_eq!(published(&h, VERIFICATION_REPEATED).len(), 1);
    let details = published(&h, VERIFICATION_UNFINISHED);
    assert_eq!(details.len(), 1);
    assert!(details[0].contains("earlier attempts: 1"), "{}", details[0]);

    // No more readings by itself.
    tokio::time::sleep(TWICE).await;
    assert_eq!(published(&h, VERIFICATION_REPEATED).len(), 1);
    assert!(stalled(&h));

    // The user's attempt withdraws the notice, and the same limit applies to it.
    let account = h.acct("a").account.id.clone();
    h.engine.retry_verification(account.clone()).await.unwrap();
    h.wait_until("the notice is withdrawn", |h| !stalled(h))
        .await;
    h.wait_until("the attempt stops too", stalled).await;
    assert_eq!(published(&h, VERIFICATION_REPEATED).len(), 1);
    assert_eq!(h.sim.mutations(&h.acct("a").subject), sent);
    assert_eq!(h.local("a").tree(), files);

    // Once readings stay current, the same request finishes the verification.
    outdating.abort();
    let _ = outdating.await;
    h.engine.retry_verification(account).await.unwrap();
    h.wait_until("the verification finishes", |h| {
        h.converged("a") && !stalled(h)
    })
    .await;
    assert_eq!(published(&h, VERIFICATION_UNFINISHED), [""; 0]);
    assert_eq!(h.sim.mutations(&h.acct("a").subject), sent);
    h.finish().await;
}

/// The service refused the download for good, so unchanged evidence never repeats it. Only the
/// user knows that the cause is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_refused_change_is_tried_again_at_the_users_request_suite_regular() {
    for service in [Service::Google, Service::Dropbox, Service::OneDrive] {
        let h = Scenario::new("refused-change")
            .service(service)
            .account("a", seed())
            .launch(Mode::Plain)
            .await;
        h.converge("a").await;
        h.inject("a", Endpoint::Download, Fault::Status(400), None);
        h.remote("a")
            .create_file(&h.remote_root("a"), "refused.txt", b"refused content");
        h.wait_until("the change is refused", |h| {
            h.blocker("a") == Some(crate::SynchronizationIssueKind::OperationFailed)
        })
        .await;
        // Registering the new item changes its evidence once, which earns another attempt.
        tokio::time::sleep(LIMIT).await;
        h.clear_faults();
        tokio::time::sleep(TWICE).await;
        assert!(!h.local("a").exists("refused.txt"), "{service:?}");

        let account = h.acct("a").account.id.clone();
        h.engine.retry_verification(account).await.unwrap();
        h.converge("a").await;
        assert_eq!(h.local("a").read("refused.txt"), b"refused content");
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn slow_transfers_are_not_a_stop_suite_regular() {
    let gate = Gate::new();
    let h = Scenario::new("stalled-transfer")
        .account("a", seed())
        .launch(Mode::Plain)
        .await;
    h.converge("a").await;
    shorten(&h).await;
    h.inject(
        "a",
        Endpoint::UploadChunk,
        Fault::Hold(gate.clone()),
        Some(1),
    );
    h.local("a").write("new.txt", b"new content");
    h.wait_gate(&gate).await;
    tokio::time::sleep(TWICE).await;
    assert_never_stopped(&h);
    gate.release();
    h.converge("a").await;
    assert_never_stopped(&h);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn an_unreachable_service_is_not_a_stop_suite_regular() {
    let h = Scenario::new("stalled-offline")
        .account("a", seed())
        .launch(Mode::Plain)
        .await;
    h.converge("a").await;
    let orchestrator = shorten(&h).await;
    let subject = h.acct("a").subject.clone();
    h.sim.set_unavailable(&subject, true);
    orchestrator.request_refresh();
    tokio::time::sleep(TWICE).await;
    assert_never_stopped(&h);
    h.sim.set_unavailable(&subject, false);
    h.converge("a").await;
    assert_never_stopped(&h);
    h.finish().await;
}

/// The default protection keeps the local copy of a file deleted in the service, and the item
/// waits for as long as that choice lasts.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_protected_deletion_is_not_a_stop_suite_regular() {
    let h = Scenario::new("stalled-protected")
        .account("a", seed())
        .launch(Mode::Plain)
        .await;
    h.converge("a").await;
    shorten(&h).await;
    h.remote("a").trash(&h.remote_id("a", "remote.txt"));
    h.refresh("a").await;
    h.wait_until("the deletion is kept waiting", |h| h.blocker("a").is_some())
        .await;
    tokio::time::sleep(TWICE).await;
    assert_never_stopped(&h);
    assert!(h.local("a").exists("remote.txt"));
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_conflict_waiting_for_the_user_is_not_a_stop_suite_regular() {
    let mut h = Scenario::new("stalled-conflict")
        .account("a", seed())
        .launch(Mode::Plain)
        .await;
    h.converge("a").await;
    shorten(&h).await;
    h.stop("a").await;
    h.local("a").write("remote.txt", b"edited here");
    h.remote("a")
        .modify(&h.remote_id("a", "remote.txt"), b"edited there");
    h.start("a", Mode::Plain).await;
    shorten(&h).await;
    h.wait_until("the conflict is reported", |h| {
        !h.unresolved_conflicts("a").is_empty()
    })
    .await;
    tokio::time::sleep(TWICE).await;
    assert_never_stopped(&h);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_pause_is_not_a_stop_suite_regular() {
    let h = Scenario::new("stalled-pause")
        .account("a", seed())
        .launch(Mode::Plain)
        .await;
    h.converge("a").await;
    let orchestrator = shorten(&h).await;
    h.engine.set_automatic_pause(Some(crate::AutomaticPause {
        reason: crate::PauseReason::MeteredNetwork,
        allow_explicit_downloads: false,
    }));
    orchestrator.outdate_readings();
    tokio::time::sleep(TWICE).await;
    assert_never_stopped(&h);
    h.engine.set_automatic_pause(None);
    h.converge("a").await;
    h.finish().await;
}

/// A one-way account keeps the changes of the other side out, for as long as it lasts.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_one_way_account_is_not_a_stop_suite_regular() {
    for direction in [
        crate::SynchronizationDirection::DownloadOnly,
        crate::SynchronizationDirection::UploadOnly,
    ] {
        let h = Scenario::new("stalled-one-way")
            .account("a", seed())
            .launch(Mode::Policy(crate::SynchronizationPreferences {
                direction,
                ..Default::default()
            }))
            .await;
        h.settle("a").await;
        shorten(&h).await;
        // Each side also gets a change that this direction never copies.
        h.local("a").write("new here.txt", b"new here");
        let root = h.remote_root("a");
        h.remote("a")
            .create_file(&root, "new there.txt", b"new there");
        h.refresh("a").await;
        tokio::time::sleep(TWICE).await;
        assert_never_stopped(&h);
        h.finish().await;
    }
}
