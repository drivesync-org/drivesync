//! Files moved right after they were saved, or over another file, without waiting for the engine.
use super::super::{local::Local, *};
use std::time::Duration;

const SERVICES: [Service; 3] = [Service::Google, Service::Dropbox, Service::OneDrive];
const MODES: [Mode; 3] = [Mode::Plain, Mode::TrashPropagation, Mode::OnDemandTrash];

/// The files named like a document that both sides hold.
fn documents(h: &Harness) -> (Vec<String>, Vec<String>) {
    let document = |path: &String| path.contains("doc") || path.contains("new");
    let local = h.local("a").tree().into_iter().map(|entry| entry.path);
    let remote = h.remote("a").tree(&h.acct("a").remote_root);
    (
        local.filter(document).collect(),
        remote
            .into_iter()
            .map(|entry| entry.path)
            .filter(document)
            .collect(),
    )
}

/// The edited item is the same one, alone at `to` on both sides.
async fn assert_moved(h: &Harness, id: &str, to: &str, content: &[u8], case: &str) {
    h.converge("a").await;
    let there = vec![to.to_owned()];
    assert_eq!(documents(h), (there.clone(), there), "{case}");
    assert_eq!(h.remote_id("a", to), id, "{case}");
    assert_eq!(h.remote("a").read(id), content, "{case}");
    assert!(h.stale_pending("a").is_none(), "{case}");
}

async fn edited(service: Service, mode: Mode) -> (Harness, String) {
    let h = Scenario::new("saved-then-moved")
        .service(service)
        .account(
            "a",
            Seed::new()
                .local_file("d/doc.txt", b"before")
                .local_file("t/other.txt", b"other"),
        )
        .launch(mode)
        .await;
    h.converge("a").await;
    let id = h.remote_id("a", "d/doc.txt");
    (h, id)
}

/// Saving replaces the file, so a move at the same instant leaves neither its identity nor its
/// path to tell which item it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_saved_and_moved_at_once_keeps_its_item_suite_regular() {
    type Move = fn(&Local);
    let moves: [(&str, &str, Move); 5] = [
        ("moved", "t/doc.txt", |local| {
            local.rename("d/doc.txt", "t/doc.txt");
        }),
        ("renamed", "d/new.txt", |local| {
            local.rename("d/doc.txt", "d/new.txt");
        }),
        ("moved twice", "new.txt", |local| {
            local.rename("d/doc.txt", "t/doc.txt");
            local.rename("t/doc.txt", "new.txt");
        }),
        ("folder moved", "t/d/doc.txt", |local| {
            local.rename("d", "t/d");
        }),
        ("saved again", "t/doc.txt", |local| {
            local.rename("d/doc.txt", "t/doc.txt");
            local.write_atomic("t/doc.txt", b"after");
        }),
    ];
    for service in SERVICES {
        for mode in MODES {
            for (name, to, change) in moves {
                for pause in [0, 5, 60] {
                    let (h, id) = edited(service, mode).await;
                    h.local("a").write_atomic("d/doc.txt", b"after");
                    tokio::time::sleep(Duration::from_millis(pause)).await;
                    change(&h.local("a"));
                    let case = format!("{service:?} {mode:?} {name} after {pause} ms");
                    assert_moved(&h, &id, to, b"after", &case).await;
                    h.finish().await;
                }
            }
        }
    }
}

/// A file that was also edited remotely is held for the user, as if it had not moved.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_saved_and_moved_against_a_remote_edit_is_held_suite_regular() {
    for service in SERVICES {
        let (h, id) = edited(service, Mode::Plain).await;
        h.remote("a").modify(&id, b"remote edit");
        h.local("a").write_atomic("d/doc.txt", b"after");
        h.local("a").rename("d/doc.txt", "t/doc.txt");
        h.settle("a").await;
        assert_eq!(h.local("a").read("t/doc.txt"), b"after");
        assert_eq!(h.remote("a").read(&id), b"remote edit");
        assert_eq!(h.unresolved_conflicts("a").len(), 1, "{service:?}");
        assert_eq!(documents(&h).1, ["d/doc.txt"], "{service:?}");
        h.finish().await;
    }
}

/// What takes the place of a moved file is another item, however it came there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_file_at_a_moved_path_is_another_item_suite_regular() {
    for service in SERVICES {
        let (h, id) = edited(service, Mode::TrashPropagation).await;
        h.local("a").rename("d/doc.txt", "t/doc.txt");
        h.local("a").write_atomic("d/doc.txt", b"another");
        h.local("a").rename("d/doc.txt", "t/new.txt");
        h.converge("a").await;
        assert_eq!(h.remote_id("a", "t/doc.txt"), id);
        assert_eq!(h.remote("a").read(&id), b"before");
        let other = h.remote_id("a", "t/new.txt");
        assert_eq!(h.remote("a").read(&other), b"another");
        h.finish().await;
    }
}

/// The upload of a file was held or its answer was lost sight of while its folder moved.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_moved_during_an_upload_leaves_nothing_pending_suite_regular() {
    for service in SERVICES {
        for mode in MODES {
            for applied in [false, true] {
                let (h, id) = edited(service, mode).await;
                let gate = Gate::new();
                let fault = if applied {
                    Fault::HoldAfterApply(gate.clone())
                } else {
                    Fault::Hold(gate.clone())
                };
                h.inject("a", Endpoint::UploadChunk, fault, Some(1));
                h.local("a").write("d/doc.txt", b"after");
                h.wait_gate(&gate).await;
                h.local("a").rename("d", "t/d");
                tokio::time::sleep(Duration::from_millis(300)).await;
                gate.release();
                let case = format!("{service:?} {mode:?} applied={applied}");
                assert_moved(&h, &id, "t/d/doc.txt", b"after", &case).await;
                h.finish().await;
            }
        }
    }
}

/// A file moved over another one and then away again: both items name the same file for a while,
/// and only the replaced one is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_that_replaced_another_can_move_on_suite_regular() {
    for service in SERVICES {
        for to in ["doc.txt", "t/doc.txt"] {
            for pause in [0, 60, 700] {
                let h = Scenario::new("replaced-then-moved")
                    .service(service)
                    .account(
                        "a",
                        Seed::new()
                            .local_file("doc.txt", b"outer")
                            .local_file("d/doc.txt", b"inner")
                            .local_file("d/keep.txt", b"keep")
                            .local_file("t/keep.txt", b"keep"),
                    )
                    .launch(Mode::TrashPropagation)
                    .await;
                h.converge("a").await;
                h.local("a").rename("doc.txt", "d/doc.txt");
                tokio::time::sleep(Duration::from_millis(pause)).await;
                h.local("a").rename("d/doc.txt", to);
                h.converge("a").await;
                let case = format!("{service:?} to {to} after {pause} ms");
                let there = vec![to.to_owned()];
                assert_eq!(documents(&h), (there.clone(), there), "{case}");
                let id = h.remote_id("a", to);
                assert_eq!(h.remote("a").read(&id), b"outer", "{case}");
                assert!(h.stale_pending("a").is_none(), "{case}");
                h.finish().await;
            }
        }
    }
}

/// While the item of a moved file is busy sending it, the file at the new place is still that
/// item: nobody is told about a conflict that does not exist.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_file_moved_while_it_is_sent_is_not_a_conflict_suite_regular() {
    for service in SERVICES {
        let seed = Seed::new()
            .local_file("d/doc.txt", b"before")
            .local_file("d/keep.txt", b"keep")
            .local_file("t/other.txt", b"other");
        let h = Scenario::new("moved-while-sent")
            .service(service)
            .concurrency(4)
            .account("a", seed)
            .launch(Mode::OnDemandTrash)
            .await;
        h.converge("a").await;
        for endpoint in [
            Endpoint::Changes,
            Endpoint::Metadata,
            Endpoint::Update,
            Endpoint::UploadStart,
            Endpoint::UploadChunk,
        ] {
            let delay = Fault::Delay(Duration::from_millis(350));
            h.inject("a", endpoint, delay, None);
        }
        let mut views = h
            .engine
            .subscribe_account_synchronization_view(&h.acct("a").account.id)
            .unwrap();
        let conflict = tokio::spawn(async move {
            while let Some(view) = views.changed().await {
                let mut pending = view.root.iter().flat_map(|root| &root.pending);
                if pending.any(|p| p.issue.kind == crate::SynchronizationIssueKind::Conflict) {
                    return;
                }
            }
        });
        h.local("a").write("d/doc.txt", b"edited");
        // Its preparation takes several requests, so it is still busy by then.
        tokio::time::sleep(Duration::from_millis(600)).await;
        h.local("a").rename("d/doc.txt", "t/doc.txt");
        h.wait_until("the item at its new place", |h| {
            h.remote_has("a", "t/doc.txt") && !h.remote_has("a", "d/doc.txt")
        })
        .await;
        h.converge("a").await;
        assert!(!conflict.is_finished(), "{service:?} reported a conflict");
        conflict.abort();
        assert_eq!(h.local("a").read("t/doc.txt"), b"edited");
        h.finish().await;
    }
}

/// The cloud moves a file while its edition is being sent. The service refuses the edition once,
/// because it was planned for the former place; nobody is told about a failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_file_moved_in_the_cloud_while_it_is_sent_is_not_a_failure_suite_regular() {
    for service in SERVICES {
        let (h, id) = edited(service, Mode::OnDemandTrash).await;
        for endpoint in [Endpoint::Changes, Endpoint::Metadata, Endpoint::UploadStart] {
            let delay = Fault::Delay(Duration::from_millis(350));
            h.inject("a", endpoint, delay, None);
        }
        let mut views = h
            .engine
            .subscribe_account_synchronization_view(&h.acct("a").account.id)
            .unwrap();
        let failure = tokio::spawn(async move {
            while let Some(view) = views.changed().await {
                let mut pending = view.root.iter().flat_map(|root| &root.pending);
                if pending.any(|p| p.issue.kind == crate::SynchronizationIssueKind::OperationFailed)
                {
                    return;
                }
            }
        });
        h.local("a").write("d/doc.txt", b"edited again");
        tokio::time::sleep(Duration::from_millis(600)).await;
        h.remote("a").rename(&id, "new.txt");
        let target = h.remote_id("a", "t");
        h.remote("a").move_to(&id, &target);
        assert_moved(&h, &id, "t/new.txt", b"edited again", "moved in the cloud").await;
        assert!(!failure.is_finished(), "{service:?} reported a failure");
        failure.abort();
        h.finish().await;
    }
}

/// Google advances the version of what a folder holds after the folder moves, and reports nothing.
/// The file is still the one that was compared, so its edition is sent and nobody sees a failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_version_that_advances_alone_does_not_hold_an_edition_back_suite_regular() {
    for moved in [false, true] {
        let seed = Seed::new()
            .local_file("d/doc.txt", b"first")
            .local_file("d/keep.txt", b"keep")
            .local_dir("t");
        let h = Scenario::new("advanced-version")
            .account("a", seed)
            .launch(Mode::OnDemandTrash)
            .await;
        h.converge("a").await;
        let ids = ["d/doc.txt", "d/keep.txt"].map(|path| h.remote_id("a", path));
        let folder = if moved { "t/d" } else { "d" };
        if moved {
            h.local("a").write_atomic("d/doc.txt", b"edited");
            h.local("a").rename("d", "t/d");
            h.wait_until("the folder at its new place", |h| h.remote_has("a", "t/d"))
                .await;
        }
        for id in &ids {
            h.remote("a").advance_version(id);
        }
        if !moved {
            h.local("a").write_atomic("d/doc.txt", b"edited");
        }
        let start = std::time::Instant::now();
        h.wait_until("the edition in the service", |h| {
            h.remote("a").read(&ids[0]) == b"edited"
        })
        .await;
        h.converge("a").await;
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the edition waited for {:?} (folder moved: {moved})",
            start.elapsed()
        );
        assert!(h.remote_has("a", &format!("{folder}/doc.txt")));
        h.finish().await;
    }
}

/// Google lists a file a moment after it accepts it. A rename in between is of that same file, so
/// it waits for the service and is never shown as a conflict.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_renamed_before_the_service_lists_it_is_not_a_conflict_suite_regular() {
    let h = Scenario::new("renamed-unlisted")
        .account("a", Seed::new().local_file("d/keep.txt", b"keep"))
        .launch(Mode::Configured)
        .await;
    h.converge("a").await;
    h.remote("a").hold_feed(true);
    h.local("a").write("d/new.txt", b"new");
    let verifying = |h: &Harness| {
        matches!(
            h.blocker("a"),
            Some(crate::SynchronizationIssueKind::DeferredFor(_))
        )
    };
    h.wait_until("the upload to await the service", verifying)
        .await;
    let id = h.remote_id("a", "d/new.txt");
    h.local("a").rename("d/new.txt", "d/named.txt");
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        assert_ne!(
            h.blocker("a"),
            Some(crate::SynchronizationIssueKind::Conflict),
            "{}",
            h.dump()
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    h.remote("a").hold_feed(false);
    h.converge("a").await;
    assert_eq!(h.remote_id("a", "d/named.txt"), id);
    assert!(!h.remote_has("a", "d/new.txt"));
    h.finish().await;
}
