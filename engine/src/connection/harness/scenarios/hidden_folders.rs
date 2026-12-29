//! Folders whose name starts with a dot stay out of the synchronization, on both sides, unless the
//! user asks for them. Whatever happens around them, neither copy may be taken for deleted.
//!
//! The common invariants expect both sides to hold the same tree. Here each scenario compares what
//! is outside hidden folders and then names what must have stayed on one side.
use super::super::{drive::Entry, *};
use crate::SynchronizationPreferences as Policy;

const SERVICES: [Service; 3] = [Service::Google, Service::Dropbox, Service::OneDrive];

fn policy(sync_hidden_folders: bool) -> Policy {
    Policy {
        confirm_deletions: false,
        sync_hidden_folders,
        ..Default::default()
    }
}

/// What both sides must have in common.
fn visible(tree: Vec<Entry>) -> Vec<Entry> {
    let mut tree: Vec<_> = tree
        .into_iter()
        .filter(|entry| {
            let folders = entry.path.split('/').count() - usize::from(!entry.directory);
            !entry
                .path
                .split('/')
                .take(folders)
                .any(|name| name.starts_with('.'))
        })
        .collect();
    tree.sort();
    tree
}

/// Waits until the Engine proves the account synchronized and both sides agree, and checks that
/// further readings change nothing.
async fn rest(h: &Harness) {
    let account = h.acct("a").account.id.clone();
    for _ in 0..2 {
        h.refresh("a").await;
        let agreed = tokio::time::timeout(Duration::from_secs(45).min(h.remaining()), async {
            loop {
                let audit = h.engine.synchronization_audit(account.clone()).await;
                let root = h.remote_root("a");
                if audit.is_ok_and(|audit| audit.initial_complete)
                    && visible(h.local("a").tree()) == visible(h.remote("a").tree(&root))
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
        if agreed.is_err() {
            h.fail("both sides never agreed outside hidden folders");
        }
        h.observe_cycles("a", 1).await;
    }
}

fn there(h: &Harness, path: &str) -> Option<Vec<u8>> {
    h.remote_has("a", path)
        .then(|| h.remote("a").read(&h.remote_id("a", path)))
}

async fn launch(service: Service, seed: Seed, hidden: bool) -> Harness {
    let h = Scenario::new("hidden-folders")
        .service(service)
        .account("a", seed)
        .launch(Mode::Policy(policy(hidden)))
        .await;
    rest(&h).await;
    h
}

/// Changes the preference while the account runs, and for every later opening.
async fn choose(h: &mut Harness, hidden: bool) {
    let request = h.acct("a").request();
    h.configure("a", request, policy(hidden)).await.unwrap();
    for (_, mode) in &mut h.started {
        *mode = Mode::Policy(policy(hidden));
    }
}

fn untouched(h: &Harness) {
    assert!(h.remote("a").trashed().is_empty(), "nothing was deleted");
}

/// Both sides hold a hidden folder that was synchronized before.
fn synchronized() -> Seed {
    Seed::new()
        .local_file("keep.txt", b"keep")
        .local_file(".codex/notes.txt", b"notes")
        .local_file(".codex/in/deep.txt", b"deep")
        .local_file("project/.git/config", b"config")
        .local_file("project/main.rs", b"main")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn hidden_folders_of_either_side_stay_there_suite_regular() {
    for service in SERVICES {
        let seed = Seed::new()
            .local_file(".local/a.txt", b"local")
            .local_file("d/.cache/deep/b.txt", b"cache")
            .local_file("d/c.txt", b"c")
            .local_file(".env", b"a hidden file")
            .remote_file(".cloud/a.txt", b"cloud")
            .remote_file("r/.cache/deep/b.txt", b"cache there")
            .remote_file("r/.config", b"another hidden file");
        let mut h = launch(service, seed, false).await;
        h.local("a").write("d/.later/x.txt", b"later");
        h.local("a").write("d/.cache/more.txt", b"more");
        let parent = h.remote_id("a", "r");
        let later = h.remote("a").create_folder(&parent, ".later");
        h.remote("a").create_file(&later, "x.txt", b"later there");
        rest(&h).await;
        h.restart_engine().await;
        rest(&h).await;
        assert_eq!(there(&h, ".env").unwrap(), b"a hidden file");
        assert_eq!(h.local("a").read("r/.config"), b"another hidden file");
        for path in [".local", "d/.cache", "d/.later"] {
            assert!(
                h.local("a").exists(path) && !h.remote_has("a", path),
                "{path}"
            );
        }
        for path in [".cloud", "r/.cache", "r/.later"] {
            assert!(
                !h.local("a").exists(path) && h.remote_has("a", path),
                "{path}"
            );
        }
        untouched(&h);
        // Asking for them brings each one to the other side.
        choose(&mut h, true).await;
        h.converge("a").await;
        assert_eq!(there(&h, "d/.cache/deep/b.txt").unwrap(), b"cache");
        assert_eq!(h.local("a").read("r/.later/x.txt"), b"later there");
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn synchronized_hidden_folders_pause_and_resume_without_deletions_suite_regular() {
    for service in SERVICES {
        let mut h = launch(service, synchronized(), true).await;
        h.converge("a").await;
        choose(&mut h, false).await;
        rest(&h).await;
        h.local("a").write(".codex/notes.txt", b"changed here");
        h.local("a").write(".codex/new.txt", b"new here");
        let config = h.remote_id("a", "project/.git/config");
        h.remote("a").modify(&config, b"changed there");
        h.local("a").write("project/main.rs", b"main 2");
        rest(&h).await;
        h.restart_engine().await;
        rest(&h).await;
        assert_eq!(there(&h, ".codex/notes.txt").unwrap(), b"notes");
        assert!(!h.remote_has("a", ".codex/new.txt"));
        assert_eq!(h.local("a").read("project/.git/config"), b"config");
        assert_eq!(there(&h, "project/main.rs").unwrap(), b"main 2");
        untouched(&h);
        choose(&mut h, true).await;
        h.converge("a").await;
        assert_eq!(there(&h, ".codex/notes.txt").unwrap(), b"changed here");
        assert_eq!(there(&h, ".codex/new.txt").unwrap(), b"new here");
        assert_eq!(h.local("a").read("project/.git/config"), b"changed there");
        untouched(&h);
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn hiding_a_synchronized_folder_renames_it_on_the_other_side_suite_regular() {
    for service in SERVICES {
        for here in [true, false] {
            let seed = Seed::new()
                .local_file("d/a.txt", b"a")
                .local_file("d/in/b.txt", b"b")
                .local_file("keep.txt", b"keep");
            let mut h = launch(service, seed, false).await;
            let folder = h.remote_id("a", "d");
            if here {
                h.local("a").rename("d", ".d");
            } else {
                h.remote("a").rename(&folder, ".d");
            }
            h.converge("a").await;
            assert_eq!(h.remote_id("a", ".d"), folder);
            assert_eq!(h.local("a").read(".d/in/b.txt"), b"b");
            // From the next session on, each side keeps its own.
            h.restart_engine().await;
            rest(&h).await;
            h.local("a").write(".d/a.txt", b"only here");
            rest(&h).await;
            assert_eq!(there(&h, ".d/a.txt").unwrap(), b"a");
            assert_eq!(there(&h, ".d/in/b.txt").unwrap(), b"b");
            untouched(&h);
            h.finish().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_folder_hidden_while_the_engine_is_closed_is_not_deleted_suite_regular() {
    for service in SERVICES {
        for here in [true, false] {
            let seed = Seed::new().local_file("d/in/b.txt", b"b");
            let mut h = launch(service, seed, false).await;
            let folder = h.remote_id("a", "d");
            h.stop("a").await;
            if here {
                h.local("a").rename("d", ".d");
            } else {
                h.remote("a").rename(&folder, ".d");
            }
            h.start("a", Mode::Policy(policy(false))).await;
            h.converge("a").await;
            assert_eq!(h.remote_id("a", ".d"), folder);
            assert_eq!(h.local("a").read(".d/in/b.txt"), b"b");
            untouched(&h);
            h.finish().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_folder_that_stops_being_hidden_reaches_the_other_side_suite_regular() {
    for service in SERVICES {
        for here in [true, false] {
            for before in [true, false] {
                // `before` tells whether it was synchronized while it was hidden.
                let mut h = launch(service, synchronized(), before).await;
                if before {
                    choose(&mut h, false).await;
                    rest(&h).await;
                } else {
                    let root = h.remote_root("a");
                    let folder = h.remote("a").create_folder(&root, ".cloud");
                    h.remote("a").create_file(&folder, "notes.txt", b"notes");
                    rest(&h).await;
                }
                if here {
                    h.local("a").rename(".codex", "codex");
                    h.local("a").rename("project/.git/config", "config.txt");
                } else {
                    let from = if before { ".codex" } else { ".cloud" };
                    h.remote("a").rename(&h.remote_id("a", from), "codex");
                }
                rest(&h).await;
                h.restart_engine().await;
                rest(&h).await;
                assert_eq!(there(&h, "codex/notes.txt").unwrap(), b"notes");
                assert_eq!(h.local("a").read("codex/notes.txt"), b"notes");
                if here {
                    assert_eq!(there(&h, "config.txt").unwrap(), b"config");
                }
                untouched(&h);
                assert!(h.unresolved_conflicts("a").is_empty());
                h.finish().await;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn deleting_a_folder_takes_its_hidden_folders_to_the_trash_suite_regular() {
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::deleting_a_folder_takes_its_hidden_folders_to_the_trash_suite_regular"
        ),
        async {
            for service in SERVICES {
                for here in [true, false] {
                    let mut h = launch(service, synchronized(), true).await;
                    choose(&mut h, false).await;
                    rest(&h).await;
                    let folder = h.remote_id("a", "project");
                    if here {
                        h.local("a").trash("project");
                    } else {
                        h.remote("a").trash(&folder);
                    }
                    rest(&h).await;
                    assert!(!h.local("a").exists("project"));
                    assert!(h.remote("a").is_trashed(&folder));
                    assert_eq!(there(&h, ".codex/notes.txt").unwrap(), b"notes");
                    assert_eq!(h.local("a").read(".codex/notes.txt"), b"notes");
                    h.finish().await;
                }
            }
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_file_moved_into_a_hidden_folder_leaves_the_synchronization_suite_regular() {
    for service in SERVICES {
        let mut h = launch(service, synchronized(), false).await;
        let id = h.remote_id("a", "keep.txt");
        h.local("a").rename("keep.txt", ".codex/keep.txt");
        rest(&h).await;
        assert!(h.remote("a").is_trashed(&id));
        assert_eq!(h.local("a").read(".codex/keep.txt"), b"keep");
        // In the service, the copy on the computer is never deleted because of it.
        let root = h.remote_root("a");
        let folder = h.remote("a").create_folder(&root, ".cloud");
        let id = h.remote_id("a", "project/main.rs");
        h.remote("a").move_to(&id, &folder);
        h.observe_cycles("a", 3).await;
        h.restart_engine().await;
        h.observe_cycles("a", 3).await;
        assert_eq!(h.local("a").read("project/main.rs"), b"main");
        assert!(!h.remote("a").is_trashed(&id));
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn hidden_folders_on_demand_keep_their_references_suite_regular() {
    for service in SERVICES {
        let seed = Seed::new()
            .remote_file(".codex/notes.txt", b"notes")
            .remote_file("d/a.txt", b"a");
        let h = Scenario::new("hidden-on-demand")
            .service(service)
            .account("a", seed)
            .prepare()
            .await;
        let mut request = h.acct("a").request();
        request.on_demand = true;
        h.configure("a", request.clone(), policy(true))
            .await
            .unwrap();
        h.wait_until("the references appear", |h| {
            h.local("a").exists(".codex/notes.txt.dsync") && h.local("a").exists("d/a.txt.dsync")
        })
        .await;
        let reference = h.local("a").read(".codex/notes.txt.dsync");
        h.configure("a", request.clone(), policy(false))
            .await
            .unwrap();
        h.observe_cycles("a", 3).await;
        assert_eq!(h.local("a").read(".codex/notes.txt.dsync"), reference);
        h.configure("a", request, policy(true)).await.unwrap();
        h.observe_cycles("a", 3).await;
        assert_eq!(h.local("a").read(".codex/notes.txt.dsync"), reference);
        assert_eq!(there(&h, ".codex/notes.txt").unwrap(), b"notes");
        untouched(&h);
        h.stop("a").await;
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_crash_while_a_folder_is_hidden_deletes_nothing_suite_regular() {
    for service in SERVICES {
        for here in [true, false] {
            for delay in [0, 40, 120, 300] {
                let seed = Seed::new()
                    .local_file("d/a.txt", b"a")
                    .local_file("d/in/b.txt", b"b")
                    .local_file("keep.txt", b"keep");
                let mut h = launch(service, seed, false).await;
                let folder = h.remote_id("a", "d");
                if here {
                    h.local("a").rename("d", ".d");
                } else {
                    h.remote("a").rename(&folder, ".d");
                }
                tokio::time::sleep(Duration::from_millis(delay)).await;
                h.crash_engine().await;
                rest(&h).await;
                h.restart_engine().await;
                rest(&h).await;
                // Interrupted or not, both copies are whole, under one name or the other.
                for tree in [h.local("a").tree(), h.remote("a").tree(&h.remote_root("a"))] {
                    for end in ["d/a.txt", "d/in/b.txt"] {
                        let copies = tree.iter().filter(|entry| entry.path.ends_with(end));
                        assert_eq!(copies.count(), 1, "{service:?} {here} {delay}: {tree:?}");
                    }
                }
                untouched(&h);
                h.finish().await;
            }
        }
    }
}
