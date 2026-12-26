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
