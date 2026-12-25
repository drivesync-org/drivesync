//! Items the user deletes on the computer and in the service. Nothing is left to propagate, and
//! the names they had are free for other items.
use super::super::*;

const SERVICES: [Service; 3] = [Service::Google, Service::Dropbox, Service::OneDrive];

/// How the same items disappear from both sides.
#[derive(Clone, Copy, Debug)]
enum Case {
    File,
    EmptyFolder,
    Tree,
    /// The child goes in the service before its folder.
    ChildFirst,
    /// The service changed the file before deleting it.
    ChangedBefore,
    /// Another folder of the same name is created here, with new content.
    RecreatedHere,
    /// Another folder of the same name is created in the service.
    RecreatedThere,
    /// Another synchronized folder takes the name here.
    RenamedOver,
}

fn seed() -> Seed {
    Seed::new()
        .remote_file("kept.txt", b"kept")
        .remote_file("file.txt", b"file")
        .remote_file("tree/first.txt", b"first")
        .remote_file("tree/nested/second.txt", b"second")
        .remote_dir("empty")
        .remote_file("other/third.txt", b"third")
}

async fn deleted(service: Service, mode: Mode, running: bool, case: Case) {
    let mut h = Scenario::new("deleted-on-both-sides")
        .service(service)
        .account("a", seed())
        .launch(mode)
        .await;
    h.converge("a").await;
    let tree = h.remote_id("a", "tree");
    if !running {
        h.stop("a").await;
    }
    let (local, remote) = (h.local("a"), h.remote("a"));
    let file = if mode == Mode::OnDemandTrash {
        "file.txt.dsync"
    } else {
        "file.txt"
    };
    let remove_tree = || std::fs::remove_dir_all(local.path("tree")).unwrap();
    match case {
        Case::File => {
            remote.trash(&h.remote_id("a", "file.txt"));
            std::fs::remove_file(local.path(file)).unwrap();
        }
        Case::EmptyFolder => {
            remote.trash(&h.remote_id("a", "empty"));
            std::fs::remove_dir(local.path("empty")).unwrap();
        }
        Case::Tree => {
            remote.trash(&tree);
            remove_tree();
        }
        Case::ChildFirst => {
            remote.trash(&h.remote_id("a", "tree/first.txt"));
            remove_tree();
            remote.trash(&tree);
        }
        Case::ChangedBefore => {
            let id = h.remote_id("a", "file.txt");
            remote.modify(&id, b"later");
            remote.rename(&id, "renamed.txt");
            remote.trash(&id);
            std::fs::remove_file(local.path(file)).unwrap();
        }
        Case::RecreatedHere => {
            remote.trash(&tree);
            remove_tree();
            local.write("tree/new.txt", b"new");
        }
        Case::RecreatedThere => {
            remote.trash(&tree);
            remove_tree();
            let folder = remote.create_folder(&h.remote_root("a"), "tree");
            remote.create_file(&folder, "new.txt", b"new");
        }
        Case::RenamedOver => {
            remote.trash(&tree);
            remove_tree();
            std::fs::rename(local.path("other"), local.path("tree")).unwrap();
        }
    }
    if !running {
        h.start("a", mode).await;
    }
    h.converge("a").await;
    assert!(h.remote_has("a", "kept.txt"));
    match case {
        Case::File | Case::ChangedBefore => {
            assert!(!h.remote_has("a", "file.txt") && !h.remote_has("a", "renamed.txt"));
        }
        Case::EmptyFolder => assert!(!h.remote_has("a", "empty")),
        Case::Tree | Case::ChildFirst => assert!(!h.remote_has("a", "tree")),
        Case::RecreatedHere | Case::RecreatedThere => {
            assert!(h.remote_has("a", "tree/new.txt"));
            assert!(!h.remote_has("a", "tree/first.txt"));
        }
        Case::RenamedOver => {
            assert!(h.remote_has("a", "tree/third.txt"));
            assert!(!h.remote_has("a", "tree/first.txt") && !h.remote_has("a", "other"));
        }
    }
    h.finish().await;
}

async fn on_every_service(cases: &[Case]) {
    for service in SERVICES {
        for case in cases {
            for (mode, running) in [
                (Mode::TrashPropagation, true),
                (Mode::TrashPropagation, false),
                (Mode::OnDemandTrash, true),
                (Mode::OnDemandTrash, false),
            ] {
                deleted(service, mode, running, *case).await;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn items_deleted_on_both_sides_are_settled_suite_regular() {
    run_isolated_trash_test(
        concat!(
            module_path!(),
            "::items_deleted_on_both_sides_are_settled_suite_regular"
        ),
        on_every_service(&[
            Case::File,
            Case::EmptyFolder,
            Case::Tree,
            Case::ChildFirst,
            Case::ChangedBefore,
        ]),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn names_of_items_deleted_on_both_sides_are_free_again_suite_regular() {
    run_isolated_trash_test(
        concat!(
            module_path!(),
            "::names_of_items_deleted_on_both_sides_are_free_again_suite_regular"
        ),
        on_every_service(&[Case::RecreatedHere, Case::RecreatedThere, Case::RenamedOver]),
    )
    .await;
}

/// A file on demand had another name here than in the service. Both are free once it is gone,
/// at the same time and also after its deletion was confirmed.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn the_name_of_a_file_deleted_on_demand_is_free_suite_regular() {
    run_isolated_trash_test(
        concat!(
            module_path!(),
            "::the_name_of_a_file_deleted_on_demand_is_free_suite_regular"
        ),
        async {
            for service in SERVICES {
                for settled in [false, true] {
                    let h = Scenario::new("deleted-on-demand-name")
                        .service(service)
                        .account("a", seed())
                        .launch(Mode::OnDemandTrash)
                        .await;
                    h.converge("a").await;
                    h.remote("a").trash(&h.remote_id("a", "file.txt"));
                    std::fs::remove_file(h.local("a").path("file.txt.dsync")).unwrap();
                    if settled {
                        h.converge("a").await;
                    }
                    h.local("a").write("file.txt", b"another");
                    h.wait_until("the new file is sent", |h| h.remote_has("a", "file.txt"))
                        .await;
                    h.converge("a").await;
                    let id = h.remote_id("a", "file.txt");
                    assert_eq!(h.remote("a").read(&id), b"another");
                    h.finish().await;
                }
            }
        },
    )
    .await;
}

/// Only a reference to a document is kept here. It names an item that is gone, and that must
/// not keep the deletion from being settled.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn documents_deleted_on_both_sides_are_settled_suite_regular() {
    run_isolated_trash_test(
        concat!(
            module_path!(),
            "::documents_deleted_on_both_sides_are_settled_suite_regular"
        ),
        async {
            for (service, mime, name, reference) in [
                (
                    Service::Google,
                    "application/vnd.google-apps.document",
                    "notes",
                    "notes.dsgdoc",
                ),
                (
                    Service::Dropbox,
                    "application/vnd.drivesync.document",
                    "notes.paper",
                    "notes.dspaper",
                ),
            ] {
                for mode in [Mode::TrashPropagation, Mode::OnDemandTrash] {
                    for running in [true, false] {
                        document_deleted(service, mime, name, reference, mode, running).await;
                    }
                }
            }
        },
    )
    .await;
}

async fn document_deleted(
    service: Service,
    mime: &str,
    name: &str,
    reference: &str,
    mode: Mode,
    running: bool,
) {
    let nested = format!("tree/{name}");
    let mut h = Scenario::new("document-deleted-on-both-sides")
        .service(service)
        .account(
            "a",
            Seed::new()
                .remote_file("kept.txt", b"kept")
                .remote_dir("tree")
                .native_file(name, mime)
                .native_file(&nested, mime),
        )
        .launch(mode)
        .await;
    h.converge("a").await;
    assert!(h.local("a").exists(reference));
    if !running {
        h.stop("a").await;
    }
    h.remote("a").trash(&h.remote_id("a", name));
    h.remote("a").trash(&h.remote_id("a", "tree"));
    std::fs::remove_file(h.local("a").path(reference)).unwrap();
    std::fs::remove_dir_all(h.local("a").path("tree")).unwrap();
    if !running {
        h.start("a", mode).await;
    }
    h.converge("a").await;
    assert!(!h.remote_has("a", name) && !h.remote_has("a", "tree"));
    assert!(h.remote_has("a", "kept.txt"));
    h.finish().await;
}

/// Google keeps no strong digest of some files that other applications sent. The Engine computes
/// it from the content, which it cannot do for a file in the trash.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn files_without_a_provider_digest_can_be_deleted_suite_regular() {
    run_isolated_trash_test(
        concat!(
            module_path!(),
            "::files_without_a_provider_digest_can_be_deleted_suite_regular"
        ),
        async {
            for mode in [Mode::TrashPropagation, Mode::OnDemandTrash] {
                for running in [true, false] {
                    for (here, there) in [(true, false), (false, true), (true, true)] {
                        eprintln!("CASE {mode:?} running={running} here={here} there={there}");
                        deleted_without_digest(mode, running, here, there).await;
                    }
                }
            }
        },
    )
    .await;
}

async fn deleted_without_digest(mode: Mode, running: bool, here: bool, there: bool) {
    let mut h = Scenario::new("deleted-without-digest")
        .account("a", seed())
        .prepare()
        .await;
    let paths = ["file.txt", "tree/first.txt", "tree/nested/second.txt"];
    for path in paths {
        h.remote("a").omit_sha256(&h.remote_id("a", path));
    }
    h.start("a", mode).await;
    h.converge("a").await;
    if !running {
        h.stop("a").await;
    }
    if there {
        h.remote("a").trash(&h.remote_id("a", "file.txt"));
        h.remote("a").trash(&h.remote_id("a", "tree"));
    }
    if here {
        let file = if mode == Mode::OnDemandTrash {
            "file.txt.dsync"
        } else {
            "file.txt"
        };
        std::fs::remove_file(h.local("a").path(file)).unwrap();
        std::fs::remove_dir_all(h.local("a").path("tree")).unwrap();
    }
    if !running {
        h.start("a", mode).await;
    }
    h.converge("a").await;
    assert!(!h.remote_has("a", "file.txt") && !h.remote_has("a", "tree"));
    assert!(!h.local("a").exists("tree"));
    h.finish().await;
}
