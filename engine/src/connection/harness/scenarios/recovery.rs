//! Failures, interruptions and recovery.
//!
//! Retries follow the Engine's own schedule (first retry after seconds), so these scenarios are
//! the slowest of the suite. Waits end on provider-visible events, never on elapsed time.
use super::{super::*, bytes};
use drive::Mutation;

const SERVICES: [Service; 3] = [Service::Google, Service::Dropbox, Service::OneDrive];

macro_rules! isolated_recovery_case {
    ($name:ident, $scenario:expr) => {
        #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
        async fn $name() {
            super::super::run_isolated_trash_test(
                concat!(module_path!(), "::", stringify!($name)),
                $scenario,
            )
            .await;
        }
    };
}

fn creates(h: &Harness, label: &str) -> usize {
    h.api_mutations(label)
        .iter()
        .filter(|m| matches!(m, Mutation::Create { .. }))
        .count()
}
fn named(h: &Harness, label: &str, name: &str) -> usize {
    h.remote(label)
        .children(&h.remote_root(label))
        .iter()
        .filter(|(n, _)| n == name)
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_failed_download_leaves_no_partial_file_and_is_retried_suite_regular() {
    let content = bytes(1, 90_000);
    let h = Scenario::new("download-fails")
        .account("a", Seed::new().remote_file("big.bin", &content))
        .prepare()
        .await;
    h.inject("a", Endpoint::Download, Fault::Status(500), Some(1));
    let mut h = h;
    h.start("a", Mode::Plain).await;
    h.wait_until("the injected download failure", |h| h.faults_hit("a") == 1)
        .await;
    assert!(
        !h.local("a").exists("big.bin"),
        "a failed transfer must not publish the file"
    );
    h.converge("a").await;
    assert_eq!(h.local("a").read("big.bin"), content);
    assert_eq!(
        h.requests("a", Endpoint::Download),
        2,
        "one failed attempt and exactly one retry"
    );
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_truncated_download_is_never_published_suite_regular() {
    let content = bytes(2, 90_000);
    let mut h = Scenario::new("download-truncated")
        .account("a", Seed::new().remote_file("big.bin", &content))
        .prepare()
        .await;
    h.inject("a", Endpoint::Download, Fault::Truncate(30_000), Some(1));
    h.start("a", Mode::Plain).await;
    h.wait_until("the truncated response", |h| h.faults_hit("a") == 1)
        .await;
    assert!(
        !h.local("a").exists("big.bin"),
        "partial content must not appear under the final name"
    );
    h.converge("a").await;
    assert_eq!(h.local("a").read("big.bin"), content);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_failed_upload_is_retried_without_duplicating_the_remote_item_suite_regular() {
    let content = bytes(3, 90_000);
    let mut h = Scenario::new("upload-fails")
        .account("a", Seed::new().local_file("up.bin", &content))
        .prepare()
        .await;
    h.inject("a", Endpoint::UploadChunk, Fault::Status(500), Some(1));
    h.start("a", Mode::Plain).await;
    h.wait_until("the injected upload failure", |h| h.faults_hit("a") == 1)
        .await;
    assert_eq!(
        named(&h, "a", "up.bin"),
        0,
        "nothing may be visible before the upload completes"
    );
    h.converge("a").await;
    assert_eq!(named(&h, "a", "up.bin"), 1);
    assert_eq!(h.remote("a").read(&h.remote_id("a", "up.bin")), content);
    assert_eq!(
        creates(&h, "a"),
        1,
        "the retry reuses the reserved identity"
    );
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_provider_outage_defers_work_and_resumes_after_recovery_suite_extended() {
    let mut h = Scenario::new("outage")
        .account("a", Seed::new().remote_file("base.txt", b"base"))
        .prepare()
        .await;
    h.start("a", Mode::Plain).await;
    h.converge("a").await;
    h.set_unavailable("a", true);
    h.note("local: create during the outage; remote: modify during the outage");
    h.local("a").write("during.txt", b"written while offline");
    h.remote("a")
        .modify(&h.remote_id("a", "base.txt"), b"base changed");
    let served = h.requests("a", Endpoint::Other)
        + h.requests("a", Endpoint::Metadata)
        + h.requests("a", Endpoint::Changes);
    h.refresh("a").await;
    h.wait_until("requests refused during the outage", |h| {
        h.sim.log().iter().filter(|l| l.status == 503).count() >= 2 && served < usize::MAX
    })
    .await;
    assert!(
        !h.converged("a"),
        "an outage must not be reported as convergence"
    );
    assert!(!h.remote_has("a", "during.txt"));
    h.set_unavailable("a", false);
    h.converge("a").await;
    assert_eq!(
        h.remote("a").read(&h.remote_id("a", "during.txt")),
        b"written while offline"
    );
    assert_eq!(h.local("a").read("base.txt"), b"base changed");
    let expected_violations = super::super::invariants::check_expected_files(
        &h,
        "a",
        &[
            ("base.txt".into(), b"base changed".to_vec()),
            ("during.txt".into(), b"written while offline".to_vec()),
        ],
    );
    assert!(expected_violations.is_empty(), "{expected_violations:#?}");
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_lost_upload_response_is_reconciled_without_duplicates_suite_extended() {
    let content = bytes(4, 90_000);
    let mut h = Scenario::new("lost-response")
        .account("a", Seed::new().local_file("lost.bin", &content))
        .prepare()
        .await;
    h.inject("a", Endpoint::UploadChunk, Fault::DropAfterApply, Some(1));
    h.start("a", Mode::Plain).await;
    h.wait_until("the lost response", |h| h.faults_hit("a") == 1)
        .await;
    h.converge("a").await;
    assert_eq!(
        named(&h, "a", "lost.bin"),
        1,
        "the applied effect must be recognized, not repeated"
    );
    assert_eq!(h.remote("a").read(&h.remote_id("a", "lost.bin")), content);
    assert_eq!(creates(&h, "a"), 1);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn restart_after_an_unconfirmed_effect_recovers_without_replay_suite_extended() {
    let content = bytes(5, 90_000);
    let mut h = Scenario::new("restart-unconfirmed")
        .account("a", Seed::new().local_file("r.bin", &content))
        .prepare()
        .await;
    h.inject("a", Endpoint::UploadChunk, Fault::DropAfterApply, Some(1));
    h.start("a", Mode::Plain).await;
    h.wait_until("the lost response", |h| h.faults_hit("a") == 1)
        .await;
    h.restart_engine().await;
    h.converge("a").await;
    assert_eq!(named(&h, "a", "r.bin"), 1);
    assert_eq!(h.remote("a").read(&h.remote_id("a", "r.bin")), content);
    assert_eq!(creates(&h, "a"), 1, "recovery must not replay the upload");
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_crash_during_an_upload_resumes_without_duplicates_suite_extended() {
    let content = bytes(6, 600_000);
    let mut h = Scenario::new("crash-upload")
        .account("a", Seed::new().local_file("c.bin", &content))
        .prepare()
        .await;
    let gate = Gate::new();
    h.inject(
        "a",
        Endpoint::UploadChunk,
        Fault::Hold(gate.clone()),
        Some(1),
    );
    h.start("a", Mode::Plain).await;
    h.wait_gate(&gate).await;
    h.note("crash while the first chunk is held by the provider");
    h.crash_engine().await;
    gate.release();
    h.converge("a").await;
    assert_eq!(named(&h, "a", "c.bin"), 1);
    assert_eq!(h.remote("a").read(&h.remote_id("a", "c.bin")), content);
    assert_eq!(creates(&h, "a"), 1);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_crash_during_a_download_never_leaves_a_corrupt_file_suite_extended() {
    let content = bytes(7, 600_000);
    let mut h = Scenario::new("crash-download")
        .account("a", Seed::new().remote_file("d.bin", &content))
        .prepare()
        .await;
    let gate = Gate::new();
    h.inject("a", Endpoint::Download, Fault::Hold(gate.clone()), Some(1));
    h.start("a", Mode::Plain).await;
    h.wait_gate(&gate).await;
    assert!(!h.local("a").exists("d.bin"));
    h.crash_engine().await;
    gate.release();
    h.converge("a").await;
    assert_eq!(h.local("a").read("d.bin"), content);
    assert!(h.api_mutations("a").is_empty());
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_failing_item_does_not_block_independent_items_and_recovers_when_the_fault_clears_suite_extended(
) {
    let (good, bad) = (bytes(8, 5_000), bytes(9, 90_000));
    let mut h = Scenario::new("one-bad-item")
        .account(
            "a",
            Seed::new()
                .remote_file("good.bin", &good)
                .remote_file("bad.bin", &bad),
        )
        .prepare()
        .await;
    let bad_id = h.remote_id("a", "bad.bin");
    h.inject_for("a", Endpoint::Download, &bad_id, Fault::Status(500), None);
    h.start("a", Mode::Plain).await;
    h.wait_until("the independent item to synchronize", |h| {
        h.local("a").exists("good.bin")
    })
    .await;
    h.wait_until("the failing item to be attempted", |h| {
        h.faults_hit("a") >= 1
    })
    .await;
    assert_eq!(h.local("a").read("good.bin"), good);
    assert!(
        !h.local("a").exists("bad.bin"),
        "a failing item must not leave a partial file"
    );
    assert!(!h.converged("a"));
    h.clear_faults();
    h.converge("a").await;
    assert_eq!(h.local("a").read("bad.bin"), bad);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_slow_provider_delays_but_never_corrupts_suite_regular() {
    let (down, up) = (bytes(10, 90_000), bytes(11, 90_000));
    let mut h = Scenario::new("slow")
        .account(
            "a",
            Seed::new()
                .remote_file("down.bin", &down)
                .local_file("up.bin", &up),
        )
        .prepare()
        .await;
    let delay = Fault::Delay(std::time::Duration::from_millis(250));
    h.inject("a", Endpoint::Download, delay.clone(), Some(2));
    h.inject("a", Endpoint::UploadChunk, delay.clone(), Some(2));
    h.inject("a", Endpoint::Changes, delay, Some(2));
    h.start("a", Mode::Plain).await;
    h.converge("a").await;
    assert_eq!(h.local("a").read("down.bin"), down);
    assert_eq!(h.remote("a").read(&h.remote_id("a", "up.bin")), up);
    assert_eq!(creates(&h, "a"), 1);
    h.finish().await;
}

/// Nothing was sent before the session of an upload is known, so what changed since is sent once.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_changed_source_after_a_lost_upload_start_is_sent_once_suite_extended() {
    // OneDrive has no session for a file that fits in one request.
    const SIZE: usize = 400_000;
    let content = bytes(12, SIZE);
    let mut h = Scenario::new("lost-request")
        .account("a", Seed::new().local_file("lost.bin", &content))
        .prepare()
        .await;
    h.inject("a", Endpoint::UploadStart, Fault::Drop, Some(1));
    h.start("a", Mode::Plain).await;
    h.wait_until("the dropped request", |h| h.faults_hit("a") == 1)
        .await;
    h.wait_until("the recovery blocker", |h| {
        h.blocker("a") == Some(crate::SynchronizationIssueKind::RecoveryRequired)
    })
    .await;
    h.wait_until("the interrupted upload in the details", |h| {
        h.view("a").is_some_and(|view| {
            view.root.as_ref().is_some_and(|root| {
                root.pending.iter().any(|pending| {
                    pending.interruption.is_some_and(|interruption| {
                        interruption.activity == crate::SynchronizationActivity::Uploading
                    })
                })
            })
        })
    })
    .await;
    h.stop_sources("a").await;
    let changed = bytes(13, SIZE);
    h.local("a").write("lost.bin", &changed);
    h.restart_engine().await;
    h.converge("a").await;
    assert_eq!(h.local("a").read("lost.bin"), changed);
    assert_eq!(named(&h, "a", "lost.bin"), 1);
    assert_eq!(h.remote("a").read(&h.remote_id("a", "lost.bin")), changed);
    h.finish().await;
}

/// A lost request to create a folder must not hold back the folder or its content.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_lost_folder_creation_is_repeated_once_suite_regular() {
    for service in [Service::Google, Service::Dropbox, Service::OneDrive] {
        for (fault, restart) in [
            (Fault::Drop, false),
            (Fault::Drop, true),
            (Fault::DropAfterApply, false),
            (Fault::DropAfterApply, true),
        ] {
            let mut h = Scenario::new("lost-folder-creation")
                .service(service)
                .account(
                    "a",
                    Seed::new().local_file("folder/inner/f.txt", b"content"),
                )
                .prepare()
                .await;
            h.inject("a", Endpoint::Create, fault, Some(1));
            h.start("a", Mode::Configured).await;
            h.wait_until("the lost request", |h| h.faults_hit("a") == 1)
                .await;
            if restart {
                h.crash_engine().await;
            }
            h.converge("a").await;
            assert_eq!(named(&h, "a", "folder"), 1, "{service:?}");
            assert!(h.remote_has("a", "folder/inner/f.txt"));
            assert_eq!(creates(&h, "a"), 3, "{service:?}: two folders and one file");
            h.finish().await;
        }
    }
}

/// What happens to the file here while the replacement of its remote content is uncertain.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Meanwhile {
    Nothing,
    Edited,
    Deleted,
}

/// A replacement never stays uncertain once the service answers, whatever happened to the file.
async fn interrupted_replacement(service: Service, landed: bool, meanwhile: Meanwhile) {
    let mut h = Scenario::new("interrupted-replacement")
        .service(service)
        .account("a", Seed::new().remote_file("f.bin", b"first"))
        .launch(Mode::TrashPropagation)
        .await;
    h.converge("a").await;
    let id = h.remote_id("a", "f.bin");
    // Without answers, only content sent in a single part can reach the service.
    let sent = bytes(21, if landed { 90_000 } else { 400_000 });
    let gate = Gate::new();
    if landed {
        h.inject("a", Endpoint::UploadChunk, Fault::DropAfterApply, None);
    } else {
        h.inject(
            "a",
            Endpoint::UploadChunk,
            Fault::Hold(gate.clone()),
            Some(1),
        );
    }
    h.local("a").write("f.bin", &sent);
    if landed {
        h.wait_until("the content to land without an answer", |h| {
            h.remote("a").read(&id) == sent
        })
        .await;
    } else {
        h.wait_gate(&gate).await;
    }
    match meanwhile {
        Meanwhile::Nothing => {}
        Meanwhile::Edited => h.local("a").write_atomic("f.bin", b"edited again"),
        Meanwhile::Deleted => h.local("a").remove("f.bin"),
    }
    h.clear_faults();
    h.crash_engine().await;
    gate.release();
    h.converge("a").await;
    match meanwhile {
        Meanwhile::Nothing => {
            assert_eq!(h.remote("a").read(&id), sent);
            assert_eq!(h.local("a").read("f.bin"), sent);
        }
        Meanwhile::Edited => {
            assert_eq!(h.remote("a").read(&id), b"edited again");
            assert_eq!(h.local("a").read("f.bin"), b"edited again");
        }
        Meanwhile::Deleted => {
            assert!(h.remote("a").is_trashed(&id));
            assert!(!h.local("a").exists("f.bin"));
        }
    }
    assert!(h.unresolved_conflicts("a").is_empty());
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn an_interrupted_replacement_is_planned_again_suite_regular() {
    for service in [Service::Google, Service::Dropbox, Service::OneDrive] {
        for meanwhile in [Meanwhile::Nothing, Meanwhile::Edited, Meanwhile::Deleted] {
            interrupted_replacement(service, false, meanwhile).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_replacement_whose_answer_was_lost_is_not_sent_again_suite_regular() {
    for service in [Service::Google, Service::Dropbox, Service::OneDrive] {
        for meanwhile in [Meanwhile::Nothing, Meanwhile::Edited, Meanwhile::Deleted] {
            interrupted_replacement(service, true, meanwhile).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn unrecorded_upload_sessions_recover_with_the_reserved_identity_suite_extended() {
    for (fault, restart, size, expired_replacement) in [
        (Fault::Drop, false, 0, false),
        (Fault::Drop, true, 600_000, false),
        (Fault::DropAfterApply, false, 90_000, false),
        (Fault::DropAfterApply, true, 600_000, false),
        (Fault::Drop, false, 90_000, true),
    ] {
        let content = bytes(14, size);
        let mut h = Scenario::new("f5-unrecorded-session")
            .account("a", Seed::new().local_file("f.bin", &content))
            .prepare()
            .await;
        h.inject("a", Endpoint::UploadStart, fault, Some(1));
        if expired_replacement {
            h.inject("a", Endpoint::UploadChunk, Fault::Status(404), Some(1));
        }
        h.start("a", Mode::Plain).await;
        h.wait_until("lost initial-session response", |h| h.faults_hit("a") == 1)
            .await;
        let inventory = h.inventory("a");
        let row = inventory
            .iter()
            .find(|s| s.local_path.as_ref().is_some_and(|p| p.ends_with("f.bin")))
            .unwrap();
        let record = row
            .pending_operations
            .iter()
            .find_map(|p| p.recovery.as_ref())
            .unwrap();
        let reserved = record.reserved_remote_id.clone().unwrap();
        let item = row.identity.item_id.clone();
        if restart {
            h.restart_engine().await;
        }
        h.converge("a").await;
        assert_eq!(h.remote_id("a", "f.bin"), reserved.0);
        assert_eq!(h.inventory("a")[0].identity.item_id, item);
        assert_eq!(h.local("a").read("f.bin"), content);
        assert_eq!(h.remote("a").read(&reserved.0), content);
        assert_eq!(creates(&h, "a"), 1);
        assert_eq!(
            h.requests("a", Endpoint::UploadStart),
            if expired_replacement { 3 } else { 2 }
        );
        h.finish().await;
    }
}

isolated_recovery_case!(
    lost_metadata_and_trash_responses_recover_without_replaying_effects_suite_extended,
    recovered_metadata_response("rename")
);
isolated_recovery_case!(
    lost_move_response_recovers_without_replaying_effects_suite_extended,
    recovered_metadata_response("move")
);
isolated_recovery_case!(
    lost_trash_response_recovers_without_replaying_effects_suite_extended,
    recovered_metadata_response("trash")
);

async fn recovered_metadata_response(case: &str) {
    let mut h = Scenario::new("f5-metadata-recovery")
        .account(
            "a",
            Seed::new().local_file("f.txt", b"preserved").local_dir("T"),
        )
        .launch(Mode::TrashPropagation)
        .await;
    h.converge("a").await;
    let id = h.remote_id("a", "f.txt");
    let gate = Gate::new();
    h.inject_for(
        "a",
        Endpoint::Update,
        &id,
        Fault::HoldAfterApply(gate.clone()),
        Some(1),
    );
    match case {
        "rename" => h.local("a").rename("f.txt", "renamed.txt"),
        "move" => h.local("a").rename("f.txt", "T/f.txt"),
        "trash" => h.local("a").trash("f.txt"),
        _ => unreachable!(),
    }
    h.wait_gate(&gate).await;
    h.crash_engine().await;
    gate.release();
    h.converge("a").await;
    match case {
        "rename" => assert_eq!(h.remote_id("a", "renamed.txt"), id),
        "move" => assert_eq!(h.remote_id("a", "T/f.txt"), id),
        "trash" => {
            assert!(h.remote("a").is_trashed(&id));
            assert!(h.in_local_trash("a", "f.txt", b"preserved"));
        }
        _ => unreachable!(),
    }
    assert_eq!(h.requests("a", Endpoint::Update), 1, "{case}");
    h.finish().await;
}

/// Stop a partial initial sync, reorganize only the remote while stopped,
/// then reopen. Material equality must not leave waits owned by the old wrapper path.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn remote_reparenting_after_partial_initial_download_retires_old_paths_suite_extended() {
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::remote_reparenting_after_partial_initial_download_retires_old_paths_suite_extended"
        ),
        async {
            for shutdown in ["graceful", "after-failures", "first-download"] {
                let mut h = Scenario::new("f4-stopped-remote-reparent")
                    .account(
                        "a",
                        Seed::new()
                            .remote_file("Backups/Documents/doc.bin", b"document")
                            .remote_file("Backups/Images/image.bin", b"image")
                            .remote_file("Backups/Videos/video.bin", b"video"),
                    )
                    .prepare()
                    .await;
                let wrapper = h.remote_id("a", "Backups");
                let directories = ["Documents", "Images", "Videos"]
                    .map(|name| (name, h.remote_id("a", &format!("Backups/{name}"))));
                let files = [
                    ("Documents/doc.bin", b"document".as_slice()),
                    ("Images/image.bin", b"image".as_slice()),
                    ("Videos/video.bin", b"video".as_slice()),
                ]
                .map(|(path, content)| {
                    (path, content, h.remote_id("a", &format!("Backups/{path}")))
                });
                h.note(format!("shutdown variant: {shutdown}"));
                let gate = Gate::new();
                if shutdown == "first-download" {
                    h.inject("a", Endpoint::Download, Fault::Hold(gate.clone()), Some(1));
                } else {
                    h.inject("a", Endpoint::Download, Fault::Status(503), None);
                }
                h.start("a", Mode::TrashPropagation).await;
                if shutdown == "first-download" {
                    h.wait_gate(&gate).await;
                    assert!(h.local("a").tree().iter().all(|e| e.directory));
                } else {
                    h.wait_until(
                        "initial directories exist without their file contents",
                        |h| {
                            directories
                                .iter()
                                .all(|(name, _)| h.local("a").exists(&format!("Backups/{name}")))
                                && h.faults_hit("a") > 0
                        },
                    )
                    .await;
                }
                assert!(files
                    .iter()
                    .all(|(path, _, _)| !h.local("a").exists(&format!("Backups/{path}"))));
                h.note("close after directory creation, before initial downloads complete");
                if shutdown != "graceful" {
                    if shutdown == "after-failures" {
                        h.clear_faults();
                        h.inject("a", Endpoint::Download, Fault::Hold(gate.clone()), Some(1));
                        h.refresh("a").await;
                        h.wait_gate(&gate).await;
                    }
                    // Leave a real interrupted download intent, then reopen without workers.
                    h.started.clear();
                    h.crash_engine().await;
                    gate.release();
                } else {
                    h.stop("a").await;
                    // Reuse the reopen seam without auto-start: edits occur with no observers.
                    h.started.clear();
                    h.crash_engine().await;
                }
                h.clear_faults();
                let root = h.remote_root("a");
                for (_, id) in &directories {
                    h.remote("a").move_to(id, &root);
                }
                h.remote("a").trash(&wrapper);
                h.note("reopen after remote reparenting and wrapper trash");
                h.start("a", Mode::TrashPropagation).await;
                h.converge("a").await;
                assert!(h.remote("a").is_trashed(&wrapper));
                assert!(!h.local("a").exists("Backups"));
                for (name, id) in directories {
                    assert_eq!(h.remote_id("a", name), id);
                }
                for (path, content, id) in files {
                    assert_eq!(h.local("a").read(path), content);
                    assert_eq!(h.remote_id("a", path), id);
                }
                assert!(h.stale_pending("a").is_none());
                assert_eq!(h.view_pending("a"), 0);
                h.finish().await;
            }
        },
    )
    .await;
}

macro_rules! metadata_in_flight_case {
    ($name:ident, $workers:expr, $action:literal) => {
        #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
        async fn $name() {
            super::super::run_isolated_trash_test(
                concat!(module_path!(), "::", stringify!($name)),
                metadata_requests_in_flight($workers, $action),
            )
            .await;
        }
    };
}
metadata_in_flight_case!(
    metadata_rename_held_before_apply_workers_1_suite_extended,
    1,
    "rename"
);
metadata_in_flight_case!(
    metadata_move_held_before_apply_workers_1_suite_extended,
    1,
    "move"
);
metadata_in_flight_case!(
    metadata_trash_held_before_apply_workers_1_suite_extended,
    1,
    "trash"
);
metadata_in_flight_case!(
    metadata_rename_held_before_apply_workers_2_suite_extended,
    2,
    "rename"
);
metadata_in_flight_case!(
    metadata_move_held_before_apply_workers_2_suite_extended,
    2,
    "move"
);
metadata_in_flight_case!(
    metadata_trash_held_before_apply_workers_2_suite_extended,
    2,
    "trash"
);
metadata_in_flight_case!(
    metadata_rename_held_before_apply_workers_4_suite_extended,
    4,
    "rename"
);
metadata_in_flight_case!(
    metadata_move_held_before_apply_workers_4_suite_extended,
    4,
    "move"
);
metadata_in_flight_case!(
    metadata_trash_held_before_apply_workers_4_suite_extended,
    4,
    "trash"
);

async fn metadata_requests_in_flight(workers: usize, action: &str) {
    let mut h = Scenario::new("metadata-request-in-flight")
        .concurrency(workers)
        .account(
            "a",
            Seed::new().local_file("f.txt", b"content").local_dir("dst"),
        )
        .launch(Mode::TrashPropagation)
        .await;
    h.converge("a").await;
    let identity = h.remote_id("a", "f.txt");
    let before = h.remote("a").revision();
    let writes_before = h.api_mutations("a").len();
    let old_request = Gate::new();
    h.inject(
        "a",
        Endpoint::Update,
        Fault::Hold(old_request.clone()),
        Some(1),
    );
    let destination = if action == "move" {
        "dst/f.txt"
    } else {
        "renamed.txt"
    };
    if action == "trash" {
        h.local("a").trash("f.txt");
    } else {
        h.local("a").rename("f.txt", destination);
    }
    h.refresh("a").await;
    h.wait_gate(&old_request).await;
    h.stop_sources("a").await;
    let capture = Gate::new();
    let retry = Gate::new();
    h.inject("a", Endpoint::List, Fault::Hold(capture.clone()), Some(1));
    h.inject("a", Endpoint::Update, Fault::Hold(retry.clone()), None);
    h.crash_engine().await;
    // Recovery diagnostics are intermediate evidence, not proof that the resumed
    // conditional request reached the provider. The gate is the causal assertion barrier.
    h.wait_gate(&retry).await;
    assert!(
        retry.arrivals() > 0,
        "unchanged metadata must resume the same conditional intent"
    );
    let retained = h
        .inventory("a")
        .iter()
        .flat_map(|s| &s.pending_operations)
        .any(|op| {
            matches!(
                op.action,
                crate::models::OperationAction::RenameRemote
                    | crate::models::OperationAction::MoveRemote
                    | crate::models::OperationAction::TrashRemote
            ) && matches!(
                op.state,
                crate::inventory::models::OperationState::Pending
                    | crate::inventory::models::OperationState::Running
                    | crate::inventory::models::OperationState::AppliedUnconfirmed
            )
        });
    assert!(retained || h.remote("a").revision() > before,
                "an unchanged remote observation cannot retire an intent while its original request can still apply");
    assert_ne!(
        h.view("a").unwrap().state.convergence,
        Convergence::Confirmed
    );
    old_request.release();
    retry.release();
    capture.release();
    h.converge("a").await;
    assert_eq!(
        h.api_mutations("a").len(),
        writes_before + 1,
        "at most one conditional mutation succeeds"
    );
    if action == "trash" {
        assert!(h.remote("a").is_trashed(&identity));
        assert_eq!(h.remote("a").read(&identity), b"content");
    } else {
        assert_eq!(h.remote_id("a", destination), identity);
        assert_eq!(h.local("a").read(destination), b"content");
    }
    h.finish().await;
}

// A failed transport does not authorize a new execution identity for a conditional write.
isolated_recovery_case!(
    dropped_metadata_requests_resume_the_original_intent_suite_extended,
    dropped_metadata_request("rename")
);
isolated_recovery_case!(
    dropped_move_request_resumes_the_original_intent_suite_extended,
    dropped_metadata_request("move")
);
isolated_recovery_case!(
    dropped_trash_request_resumes_the_original_intent_suite_extended,
    dropped_metadata_request("trash")
);

async fn dropped_metadata_request(action: &str) {
    let mut h = Scenario::new("metadata-request-dropped")
        .concurrency(2)
        .account(
            "a",
            Seed::new().local_file("f.txt", b"content").local_dir("dst"),
        )
        .launch(Mode::TrashPropagation)
        .await;
    h.converge("a").await;
    let identity = h.remote_id("a", "f.txt");
    let writes = h.api_mutations("a").len();
    h.inject("a", Endpoint::Update, Fault::Drop, Some(1));
    let retry = Gate::new();
    h.inject("a", Endpoint::Update, Fault::Hold(retry.clone()), None);
    let destination = if action == "move" {
        "dst/f.txt"
    } else {
        "renamed.txt"
    };
    if action == "trash" {
        h.local("a").trash("f.txt");
    } else {
        h.local("a").rename("f.txt", destination);
    }
    h.refresh("a").await;
    h.wait_until("the request was dropped before its effect", |h| {
        h.faults_hit("a") >= 1
    })
    .await;
    h.crash_engine().await;
    h.wait_gate(&retry).await;
    let executions: Vec<_> = h
        .inventory("a")
        .iter()
        .flat_map(|s| &s.pending_operations)
        .filter(|op| {
            matches!(
                op.action,
                crate::models::OperationAction::RenameRemote
                    | crate::models::OperationAction::MoveRemote
                    | crate::models::OperationAction::TrashRemote
            )
        })
        .map(|op| op.id.clone())
        .collect();
    assert_eq!(
        executions.len(),
        1,
        "resumption must reuse the durable intent"
    );
    retry.release();
    h.converge("a").await;
    let after: Vec<_> = h
        .inventory("a")
        .iter()
        .flat_map(|s| &s.pending_operations)
        .filter(|op| {
            matches!(
                op.action,
                crate::models::OperationAction::RenameRemote
                    | crate::models::OperationAction::MoveRemote
                    | crate::models::OperationAction::TrashRemote
            )
        })
        .map(|op| op.id.clone())
        .collect();
    assert_eq!(after, executions);
    assert_eq!(h.api_mutations("a").len(), writes + 1);
    if action == "trash" {
        assert!(h.remote("a").is_trashed(&identity));
    } else {
        assert_eq!(h.remote_id("a", destination), identity);
    }
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_changed_source_during_metadata_recovery_never_advances_baseline_suite_extended() {
    let mut h = Scenario::new("metadata-recovery-source-changed")
        .account("a", Seed::new().local_file("f.txt", b"original"))
        .launch(Mode::Plain)
        .await;
    h.converge("a").await;
    let old = Gate::new();
    h.inject("a", Endpoint::Update, Fault::Hold(old.clone()), Some(1));
    h.local("a").rename("f.txt", "renamed.txt");
    h.refresh("a").await;
    h.wait_gate(&old).await;
    h.stop_sources("a").await;
    let retry = Gate::new();
    h.inject("a", Endpoint::Update, Fault::Hold(retry.clone()), None);
    h.crash_engine().await;
    h.wait_until(
        "recovery reached the held retry or reported its assessment",
        |h| {
            retry.arrivals() > 0
                || h.inventory("a")
                    .iter()
                    .flat_map(|s| &s.pending_operations)
                    .any(|op| {
                        op.action == crate::models::OperationAction::RenameRemote
                            && op.recovery_diagnostic.is_some()
                    })
        },
    )
    .await;
    assert!(
        retry.arrivals() > 0,
        "conditional retry was not dispatched: {}",
        h.dump()
    );
    h.local("a")
        .write("renamed.txt", b"new source during recovery");
    old.release();
    retry.release();
    h.wait_until("the changed source remains protected by recovery", |h| {
        h.blocker("a") == Some(crate::SynchronizationIssueKind::RecoveryRequired)
    })
    .await;
    assert_ne!(
        h.view("a").unwrap().state.convergence,
        Convergence::Confirmed
    );
    assert_eq!(
        h.local("a").read("renamed.txt"),
        b"new source during recovery"
    );
    let inventory = h.inventory("a");
    let item = inventory
        .iter()
        .find(|s| s.identity.remote_id.is_some())
        .unwrap();
    assert_eq!(
        item.baseline.remote.as_ref().unwrap().name,
        crate::models::Evidence::Known("f.txt".into())
    );
    assert!(item.pending_operations.iter().any(|op| op.action
        == crate::models::OperationAction::RenameRemote
        && op.state != crate::inventory::models::OperationState::Confirmed));
    h.finish().await;
}

/// Nothing requests a refresh here: only the Engine's own retries can finish the download,
/// because sources do not deliver an unchanged read again.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_failed_download_is_retried_without_new_evidence_suite_regular() {
    let mut h = Scenario::new("download-alone")
        .account("a", Seed::new().remote_file("down.bin", &bytes(4, 90_000)))
        .prepare()
        .await;
    h.inject("a", Endpoint::Download, Fault::Status(500), Some(2));
    h.start("a", Mode::Plain).await;
    h.wait_until("the download to be retried without a request", |h| {
        h.converged("a")
    })
    .await;
    assert_eq!(h.faults_hit("a"), 2);
    h.finish().await;
}

/// Large enough for its bytes to be kept when the download is interrupted.
const LARGE: usize = 9 * 1024 * 1024 + 17;

fn kept_downloads(h: &Harness) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(h.local("a").path(".drivesync/downloads"))
        .map(|entries| entries.map(|entry| entry.unwrap().path()).collect())
        .unwrap_or_default()
}
/// Downloads of the account answered with a part of the file.
fn continued(h: &Harness) -> usize {
    h.sim
        .log()
        .iter()
        .filter(|l| l.endpoint == Endpoint::Download && l.status == 206)
        .count()
}
/// A large download cut after 5 MiB, with the connection failing until the faults are cleared.
async fn cut_download(name: &'static str, service: Service, content: &[u8]) -> Harness {
    let mut h = Scenario::new(name)
        .service(service)
        .account("a", Seed::new().remote_file("large.bin", content))
        .prepare()
        .await;
    h.inject("a", Endpoint::Download, Fault::Truncate(5 << 20), Some(1));
    h.inject("a", Endpoint::Download, Fault::Drop, None);
    h.start("a", Mode::Plain).await;
    h.wait_until("an attempt after the cut", |h| h.faults_hit("a") >= 2)
        .await;
    assert!(!h.local("a").exists("large.bin"));
    let kept = kept_downloads(&h);
    assert_eq!(kept.len(), 1);
    let length = std::fs::metadata(&kept[0]).unwrap().len();
    assert!(length > 0 && length <= 5 << 20, "{length}");
    h
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn an_interrupted_large_download_continues_suite_regular() {
    for service in [Service::Google, Service::Dropbox, Service::OneDrive] {
        for crash in [false, true] {
            let content = bytes(31, LARGE);
            let mut h = cut_download("download-continues", service, &content).await;
            if crash {
                h.crash_engine().await;
            }
            h.clear_faults();
            h.converge("a").await;
            assert_eq!(h.local("a").read("large.bin"), content);
            assert_eq!(continued(&h), 1, "{service:?} crash={crash}");
            assert!(kept_downloads(&h).is_empty());
            h.finish().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn damaged_bytes_of_an_interrupted_download_are_received_again_suite_regular() {
    for service in [Service::Google, Service::Dropbox] {
        let content = bytes(32, LARGE);
        let h = cut_download("download-damaged", service, &content).await;
        let kept = kept_downloads(&h).remove(0);
        let length = std::fs::metadata(&kept).unwrap().len() as usize;
        std::fs::write(&kept, vec![0; length]).unwrap();
        h.clear_faults();
        h.converge("a").await;
        assert_eq!(h.local("a").read("large.bin"), content);
        assert!(kept_downloads(&h).is_empty());
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn an_interrupted_download_is_not_mixed_with_a_newer_version_suite_regular() {
    for service in [Service::Google, Service::Dropbox] {
        let h = cut_download("download-replaced", service, &bytes(33, LARGE)).await;
        let newer = bytes(34, LARGE);
        h.remote("a").modify(&h.remote_id("a", "large.bin"), &newer);
        h.clear_faults();
        h.converge("a").await;
        assert_eq!(h.local("a").read("large.bin"), newer);
        assert!(kept_downloads(&h).is_empty());
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_large_download_continues_when_requested_again_suite_regular() {
    for service in [Service::Google, Service::Dropbox] {
        let content = bytes(35, LARGE);
        let h = Scenario::new("download-cancelled")
            .service(service)
            .account("a", Seed::new().remote_file("large.bin", &content))
            .launch(Mode::OnDemand)
            .await;
        h.converge("a").await;
        let descriptor = h.local("a").path("large.bin.dsync");
        let item = crate::placeholder::Placeholder::decode(&h.local("a").read("large.bin.dsync"))
            .unwrap()
            .identity()
            .item_id
            .clone();
        let gate = Gate::new();
        h.inject("a", Endpoint::Download, Fault::Truncate(5 << 20), Some(1));
        h.inject("a", Endpoint::Download, Fault::Hold(gate.clone()), Some(1));
        let engine = h.engine.clone();
        let path = descriptor.clone();
        let request = tokio::spawn(async move { engine.materialize_path(path).await });
        // The second attempt goes on by itself with the bytes of the first one, for the same
        // caller, until the user gives it up.
        h.wait_gate(&gate).await;
        assert!(!request.is_finished());
        let account = h.acct("a").account.id.clone();
        assert!(h
            .engine
            .cancel_materialization(account, item)
            .await
            .unwrap());
        assert_eq!(
            request.await.unwrap().unwrap_err().kind,
            crate::EngineErrorKind::Synchronization(
                crate::SynchronizationErrorKind::MaterializationCancelled
            )
        );
        gate.release();
        h.converge("a").await;
        assert!(!h.local("a").exists("large.bin"));
        assert_eq!(kept_downloads(&h).len(), 1, "{service:?}");

        let opened = h.engine.materialize_path(descriptor).await.unwrap();
        assert_eq!(std::fs::read(opened).unwrap(), content);
        h.converge("a").await;
        assert!(kept_downloads(&h).is_empty(), "{service:?}");
        assert!(continued(&h) >= 1, "{service:?}");
        h.finish().await;
    }
}

fn waits_for_another_attempt(h: &Harness) -> bool {
    h.view("a")
        .and_then(|view| view.root.clone())
        .is_some_and(|root| {
            root.pending.iter().any(|entry| {
                entry.issue.kind == crate::SynchronizationIssueKind::OperationFailed
                    && entry.issue.retryable
            }) && root.recent.iter().any(|result| {
                result.kind == crate::sync_view::ActionKind::Materialize
                    && result.requested
                    && result.outcome == crate::sync_view::Outcome::Interrupted
            })
        })
}

/// The connection is lost while a requested file comes down, and returns later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_requested_download_outlives_a_lost_connection_suite_regular() {
    for service in [Service::Google, Service::Dropbox, Service::OneDrive] {
        let content = bytes(36, LARGE);
        let h = Scenario::new("download-outage")
            .service(service)
            .account("a", Seed::new().remote_file("large.bin", &content))
            .launch(Mode::OnDemand)
            .await;
        h.converge("a").await;
        h.inject("a", Endpoint::Download, Fault::Truncate(5 << 20), Some(1));
        h.inject("a", Endpoint::Download, Fault::Drop, None);
        let engine = h.engine.clone();
        let path = h.local("a").path("large.bin.dsync");
        let request = tokio::spawn(async move { engine.materialize_path(path).await });
        h.wait_until(
            "the interrupted download to wait",
            waits_for_another_attempt,
        )
        .await;
        h.set_unavailable("a", true);
        // Longer than the wait for the verdict on one failed attempt.
        tokio::time::sleep(std::time::Duration::from_secs(12)).await;
        assert!(!request.is_finished(), "{service:?}");
        assert!(waits_for_another_attempt(&h), "{service:?}");
        h.set_unavailable("a", false);
        h.clear_faults();
        let opened = tokio::time::timeout(h.remaining(), request)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(std::fs::read(opened).unwrap(), content);
        assert!(continued(&h) >= 1, "{service:?}");
        h.converge("a").await;
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_download_waiting_for_the_connection_can_be_given_up_suite_regular() {
    let content = bytes(37, LARGE);
    let mut h = Scenario::new("download-outage-cancel")
        .account("a", Seed::new().remote_file("large.bin", &content))
        .launch(Mode::OnDemand)
        .await;
    h.converge("a").await;
    let descriptor = h.local("a").path("large.bin.dsync");
    let item = crate::placeholder::Placeholder::decode(&h.local("a").read("large.bin.dsync"))
        .unwrap()
        .identity()
        .item_id
        .clone();
    h.inject("a", Endpoint::Download, Fault::Drop, None);
    let engine = h.engine.clone();
    let path = descriptor.clone();
    let request = tokio::spawn(async move { engine.materialize_path(path).await });
    h.wait_until(
        "the interrupted download to wait",
        waits_for_another_attempt,
    )
    .await;
    let account = h.acct("a").account.id.clone();
    assert!(h
        .engine
        .cancel_materialization(account, item)
        .await
        .unwrap());
    assert_eq!(
        request.await.unwrap().unwrap_err().kind,
        crate::EngineErrorKind::Synchronization(
            crate::SynchronizationErrorKind::MaterializationCancelled
        )
    );
    h.clear_faults();
    h.converge("a").await;
    let count = h.requests("a", Endpoint::Download);
    h.restart_engine().await;
    h.start("a", Mode::OnDemand).await;
    h.converge("a").await;
    assert_eq!(h.requests("a", Endpoint::Download), count);
    assert!(!h.local("a").exists("large.bin"));
    let opened = h.engine.materialize_path(descriptor).await.unwrap();
    assert_eq!(std::fs::read(opened).unwrap(), content);
    h.converge("a").await;
    h.finish().await;
}

/// Access can end between two requests. What the service refused for that had no effect, so it is
/// tried again by itself, and an answered deletion is not asked about again.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_change_refused_as_access_ends_is_sent_again_suite_regular() {
    for service in SERVICES {
        let h = Scenario::new("access-ended")
            .service(service)
            .account(
                "a",
                Seed::new()
                    .local_file("d/doc.txt", b"content")
                    .local_file("name.txt", b"content"),
            )
            .launch(Mode::Configured)
            .await;
        h.converge("a").await;
        let folder = h.remote_id("a", "d");
        std::fs::remove_dir_all(h.local("a").path("d")).unwrap();
        h.refresh("a").await;
        // The folder is only asked about once it is empty.
        for path in ["d/doc.txt", "d"] {
            let asked = super::preferences::proposals(&h, "a", 1).await.remove(0);
            assert_eq!(asked.path, std::path::Path::new(path));
            h.inject("a", Endpoint::Update, Fault::Status(401), Some(1));
            let account = h.acct("a").account.id.clone();
            assert!(h
                .engine
                .answer_deletions(account, vec![asked.id], true)
                .await
                .unwrap());
        }
        h.converge("a").await;
        assert!(h.remote("a").is_trashed(&folder), "{service:?}");

        h.inject("a", Endpoint::Update, Fault::Status(401), Some(1));
        h.local("a").rename("name.txt", "other.txt");
        h.converge("a").await;
        assert!(h.remote_has("a", "other.txt"), "{service:?}");

        h.inject("a", Endpoint::UploadStart, Fault::Status(401), Some(1));
        let content = bytes(43, LARGE);
        h.local("a").write("new.bin", &content);
        h.converge("a").await;
        assert_eq!(h.remote("a").read(&h.remote_id("a", "new.bin")), content);
        assert_eq!(h.faults_hit("a"), 4, "{service:?}");
        h.finish().await;
    }
}

/// A large file can take longer to send than the access it started with lasts.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn an_upload_outlasts_the_access_it_started_with_suite_regular() {
    for service in SERVICES {
        let h = Scenario::new("access-during-upload")
            .service(service)
            .account("a", Seed::new().local_file("edited.bin", b"before"))
            .launch(Mode::Plain)
            .await;
        h.converge("a").await;
        h.limit_access("a", Duration::from_secs(2));
        // The parts that Google receives are larger, so there are fewer of them.
        let pause = if service == Service::Google {
            1500
        } else {
            100
        };
        let slow = Fault::Delay(Duration::from_millis(pause));
        h.inject("a", Endpoint::UploadChunk, slow, None);
        for name in ["new.bin", "edited.bin"] {
            let sessions = h.requests("a", Endpoint::UploadStart);
            let content = bytes(47, LARGE);
            h.local("a").write(name, &content);
            h.converge("a").await;
            assert_eq!(h.remote("a").read(&h.remote_id("a", name)), content);
            assert_eq!(
                h.requests("a", Endpoint::UploadStart),
                sessions + 1,
                "{service:?} {name}"
            );
        }
        h.finish().await;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Interrupted {
    Download,
    Update,
    Upload,
    Rename,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Changed {
    Renamed,
    Moved,
    Edited,
}

/// The item changes in the service while the Engine is away, after the effect was interrupted.
/// Nobody has to ask for anything: the old effect ends and the item is analyzed again.
async fn changed_in_the_service(service: Service, interrupted: Interrupted, changed: Changed) {
    let case = format!("{service:?} {interrupted:?} {changed:?}");
    let sent = bytes(31, 90_000);
    let seed = Seed::new().remote_dir("other");
    let seed = match interrupted {
        Interrupted::Download => seed.remote_file("f.bin", &sent),
        Interrupted::Upload => seed.local_file("f.bin", &sent),
        Interrupted::Update | Interrupted::Rename => seed.remote_file("f.bin", b"first"),
    };
    let mut h = Scenario::new("changed-in-the-service")
        .service(service)
        .account("a", seed)
        .prepare()
        .await;
    let gate = Gate::new();
    let hold = |h: &Harness, endpoint| {
        h.inject("a", endpoint, Fault::Hold(gate.clone()), Some(1));
    };
    match interrupted {
        Interrupted::Download => hold(&h, Endpoint::Download),
        Interrupted::Upload => {
            h.inject("a", Endpoint::UploadChunk, Fault::DropAfterApply, None);
        }
        _ => {}
    }
    h.start("a", Mode::Configured).await;
    match interrupted {
        Interrupted::Update => {
            h.converge("a").await;
            hold(&h, Endpoint::Download);
            h.remote("a").modify(&h.remote_id("a", "f.bin"), &sent);
            h.refresh("a").await;
        }
        Interrupted::Rename => {
            h.converge("a").await;
            h.inject("a", Endpoint::Update, Fault::DropAfterApply, None);
            h.local("a").rename("f.bin", "here.bin");
            h.refresh("a").await;
        }
        _ => {}
    }
    let name = if interrupted == Interrupted::Rename {
        "here.bin"
    } else {
        "f.bin"
    };
    if matches!(interrupted, Interrupted::Upload | Interrupted::Rename) {
        h.wait_until("the change to land without an answer", |h| {
            h.remote_has("a", name)
        })
        .await;
    } else {
        h.wait_gate(&gate).await;
    }
    let id = h.remote_id("a", name);
    h.stop_sources("a").await;
    h.clear_faults();
    match changed {
        Changed::Renamed => h.remote("a").rename(&id, "there.bin"),
        Changed::Moved => {
            let folder = h.remote_id("a", "other");
            h.remote("a").move_to(&id, &folder);
        }
        Changed::Edited => h.remote("a").modify(&id, b"edited there"),
    }
    h.crash_engine().await;
    gate.release();
    h.converge("a").await;
    let (path, content): (String, &[u8]) = match (changed, interrupted) {
        (Changed::Renamed, _) => ("there.bin".into(), &sent),
        (Changed::Moved, _) => (format!("other/{name}"), &sent),
        (Changed::Edited, _) => (name.into(), b"edited there"),
    };
    let content = if interrupted == Interrupted::Rename && changed != Changed::Edited {
        b"first"
    } else {
        content
    };
    assert_eq!(h.local("a").read(&path), content, "{case}");
    assert_eq!(h.remote_id("a", &path), id, "{case}");
    assert_eq!(h.remote("a").read(&id), content, "{case}");
    let files = h.remote("a").index(&h.remote_root("a")).len();
    assert_eq!(files, 2, "{case}: one folder and one file");
    h.finish().await;
}

const CHANGES: [Changed; 3] = [Changed::Renamed, Changed::Moved, Changed::Edited];

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn an_interrupted_download_follows_its_item_suite_regular() {
    for service in SERVICES {
        for changed in CHANGES {
            changed_in_the_service(service, Interrupted::Download, changed).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn an_interrupted_update_follows_its_item_suite_regular() {
    for service in SERVICES {
        for changed in CHANGES {
            changed_in_the_service(service, Interrupted::Update, changed).await;
        }
    }
}

/// Only Google Drive tells whose creation an item with another name or content is.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn an_unanswered_upload_follows_its_item_suite_regular() {
    for changed in CHANGES {
        changed_in_the_service(Service::Google, Interrupted::Upload, changed).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn an_unanswered_rename_follows_its_item_suite_regular() {
    for changed in CHANGES {
        changed_in_the_service(Service::Google, Interrupted::Rename, changed).await;
    }
}

/// The folder is renamed here while the content of one of its files is being received.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn an_interrupted_update_follows_its_renamed_folder_suite_regular() {
    for service in SERVICES {
        let content = bytes(32, 90_000);
        let mut h = Scenario::new("update-in-a-renamed-folder")
            .service(service)
            .account("a", Seed::new().remote_file("dir/f.bin", b"first"))
            .launch(Mode::Configured)
            .await;
        h.converge("a").await;
        let id = h.remote_id("a", "dir/f.bin");
        let gate = Gate::new();
        h.inject("a", Endpoint::Download, Fault::Hold(gate.clone()), Some(1));
        h.remote("a").modify(&id, &content);
        h.refresh("a").await;
        h.wait_gate(&gate).await;
        h.stop_sources("a").await;
        h.local("a").rename("dir", "renamed");
        h.crash_engine().await;
        gate.release();
        h.converge("a").await;
        assert_eq!(h.local("a").read("renamed/f.bin"), content, "{service:?}");
        assert_eq!(h.remote_id("a", "renamed/f.bin"), id, "{service:?}");
        h.finish().await;
    }
}

/// A locked keyring hides the access to the account, so nothing can be confirmed until then.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_locked_keyring_is_told_and_unlocking_it_settles_what_was_interrupted_suite_regular() {
    for by_user_here in [true, false] {
        let mut h = Scenario::new("locked-keyring")
            .account("a", Seed::new().local_file("f.bin", &[7; 90_000]))
            .prepare()
            .await;
        h.inject("a", Endpoint::UploadChunk, Fault::DropAfterApply, None);
        h.start("a", Mode::Configured).await;
        h.wait_until("the upload to land", |h| h.remote_has("a", "f.bin"))
            .await;
        h.stop_sources("a").await;
        h.clear_faults();
        h.vault.lock(true);
        h.crash_engine().await;
        let account = h.acct("a").account.id.clone();
        let codes = |h: &Harness| -> Vec<_> {
            h.engine
                .synchronization_failure_details(&account)
                .into_iter()
                .map(|failure| failure.code)
                .collect()
        };
        h.wait_until("the locked keyring", |h| {
            codes(h).iter().any(|code| code == crate::KEYRING_LOCKED)
        })
        .await;
        assert!(!codes(&h)
            .iter()
            .any(|code| code == crate::REMOTE_READ_FAILURE));
        if by_user_here {
            h.engine.unlock_credentials(account.clone()).await.unwrap();
        } else {
            h.vault.lock(false);
        }
        h.converge("a").await;
        assert!(codes(&h).is_empty());
        h.finish().await;
    }
}
