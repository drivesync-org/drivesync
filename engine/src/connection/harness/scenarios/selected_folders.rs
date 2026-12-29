//! Accounts whose folders were selected one by one, from one to five of them.
use super::super::{local::Local, *};
use super::preferences::proposals;
use crate::{FolderMoveKind, SelectedFoldersView, SynchronizationErrorKind};

const NAMES: [&str; 5] = ["Photos", "Projects", "Music", "Receipts", "Trips"];
const SERVICES: [Service; 3] = [Service::Google, Service::Dropbox, Service::OneDrive];

/// The first `count` folders, each with a file on both sides that names it.
fn folders(count: usize) -> Vec<(&'static str, Seed)> {
    NAMES[..count]
        .iter()
        .map(|name| {
            let seed = Seed::new()
                .remote_file("inside/cloud.txt", format!("cloud {name}").as_bytes())
                .local_file("here.txt", format!("here {name}").as_bytes());
            (*name, seed)
        })
        .collect()
}

fn paths(local: &Local) -> Vec<String> {
    let files = local.tree().into_iter().filter(|entry| !entry.directory);
    files.map(|entry| entry.path).collect()
}

fn told(h: &Harness, label: &str) -> SelectedFoldersView {
    h.engine
        .selected_folders(&h.acct(label).account.id)
        .expect("an account with selected folders")
}

/// Waits for the account to tell a move, and checks what it says.
async fn move_told(h: &Harness, kind: FolderMoveKind, name: &str, items: usize, places: [&str; 2]) {
    h.wait_until("the move to be told", |h| {
        told(h, places[0])
            .moves
            .iter()
            .any(|told| told.kind == kind && told.items == items)
    })
    .await;
    let moves = told(h, places[0]).moves;
    assert_eq!(moves.len(), 1, "{moves:?}");
    assert_eq!(moves[0].name, name);
    assert_eq!([moves[0].from.as_str(), moves[0].to.as_str()], places);
}

async fn no_question(h: &Harness, label: &str) {
    let account = h.acct(label).account.id.clone();
    let questions = h.engine.pending_deletions(account).await.unwrap();
    assert!(questions.is_empty(), "{questions:?}");
}

async fn both(service: Service, mode: Mode, count: usize) -> Harness {
    let h = Scenario::new("selected-folders")
        .service(service)
        .selected("a", &folders(count))
        .launch(mode)
        .await;
    h.converge_all().await;
    h
}

/// Every folder exchanges its own changes, in both directions, and nothing reaches another one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_to_five_folders_synchronize_apart_suite_regular() {
    for service in SERVICES {
        for count in 1..=5 {
            let mut h = both(service, Mode::Configured, count).await;
            for round in 0..2 {
                for name in &NAMES[..count] {
                    let (local, remote) = (h.local(name), h.remote(name));
                    local.write("here.txt", format!("edited {name} {round}").as_bytes());
                    local.write(&format!("new {round}.txt"), name.as_bytes());
                    let id = h.remote_id(name, "inside/cloud.txt");
                    remote.modify(&id, format!("changed {name} {round}").as_bytes());
                }
                h.converge_all().await;
                for name in &NAMES[..count] {
                    let local = h.local(name);
                    let expected = |what: &str| format!("{what} {name} {round}").into_bytes();
                    assert_eq!(local.read("inside/cloud.txt"), expected("changed"));
                    let id = h.remote_id(name, "here.txt");
                    assert_eq!(h.remote(name).read(&id), expected("edited"));
                    assert_eq!(paths(&local).len(), 3 + round, "{:?}", paths(&local));
                }
                if round == 0 {
                    h.restart_engine().await;
                    h.converge_all().await;
                }
            }
            let account = h.acct(NAMES[0]).account.id.clone();
            let view = told(&h, NAMES[0]);
            assert_eq!(view.folders.len(), count);
            assert!(view.moves.is_empty());
            h.wait_until("the account to be synchronized as a whole", |h| {
                let view = h.engine.account_synchronization_view(&account).unwrap();
                view.state.convergence == Convergence::Confirmed
            })
            .await;
            let catalog = h.engine.item_synchronization_states(account.clone()).await;
            let catalog = catalog.unwrap().unwrap();
            for name in &NAMES[..count] {
                let path = PathBuf::from(name).join("inside/cloud.txt");
                assert!(catalog
                    .items
                    .iter()
                    .any(|item| item.item.local_path.as_ref() == Some(&path)));
            }
            // One account and one sign-in, however many folders it has.
            let listed = h
                .engine
                .list_accounts(crate::ListAccountsRequest { provider: None })
                .await
                .unwrap();
            assert_eq!(listed.accounts.len(), 1);
            assert_eq!(h.engine.synchronization_view().accounts.len(), 1);
            h.finish().await;
        }
    }
}

/// A downloaded file or folder is added to its new place before the old copy goes to the trash
/// of the service, and the user is told instead of asked.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moving_downloaded_items_between_folders_asks_nothing_suite_regular() {
    type Change = fn(&Local, &Local);
    let cases: [(&str, &str, usize, Change); 4] = [
        ("file", "here.txt", 1, |from, to| {
            std::fs::rename(from.path("here.txt"), to.path("moved.txt")).unwrap();
        }),
        ("folder", "inside", 2, |from, to| {
            std::fs::rename(from.path("inside"), to.path("moved")).unwrap();
        }),
        ("edited file", "here.txt", 1, |from, to| {
            from.write("here.txt", b"edited and moved");
            std::fs::rename(from.path("here.txt"), to.path("moved.txt")).unwrap();
        }),
        ("file edited there", "here.txt", 1, |from, to| {
            std::fs::rename(from.path("here.txt"), to.path("moved.txt")).unwrap();
            to.write("moved.txt", b"edited there");
        }),
    ];
    for service in SERVICES {
        for (case, name, items, change) in cases {
            let h = both(service, Mode::Configured, 3).await;
            let (from, to) = (h.local("Photos"), h.local("Projects"));
            let old = h.remote_id("Photos", name);
            change(&from, &to);
            h.wait_until("the old copy to leave", |h| {
                !h.remote_has("Photos", name) && h.remote("Photos").is_trashed(&old)
            })
            .await;
            no_question(&h, "Photos").await;
            h.converge_all().await;
            assert!(!from.exists(name), "{service:?} {case}");
            assert_eq!(paths(&to).len(), 3, "{service:?} {case}");
            move_told(
                &h,
                FolderMoveKind::Moved,
                name,
                items,
                ["Photos", "Projects"],
            )
            .await;
            assert!(told(&h, "Photos").moves.iter().all(|m| m.to != "Music"));
            h.finish().await;
        }
    }
}

/// Moving in the service moves the local copy, without a question.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moving_in_the_service_between_folders_asks_nothing_suite_regular() {
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::moving_in_the_service_between_folders_asks_nothing_suite_regular"
        ),
        async {
            for service in SERVICES {
                let h = Scenario::new("moved-in-the-service")
                    .service(service)
                    .selected(
                        "a",
                        &[
                            ("Photos", Seed::new().remote_file("trip/a.jpg", b"picture")),
                            ("Projects", Seed::new().remote_file("plan.txt", b"plan")),
                            ("Music", Seed::new()),
                        ],
                    )
                    .launch(Mode::Configured)
                    .await;
                h.converge_all().await;
                let id = h.remote_id("Photos", "trip");
                h.remote("Photos").move_to(&id, &h.remote_root("Projects"));
                h.refresh("Photos").await;
                h.refresh("Projects").await;
                h.converge_all().await;
                no_question(&h, "Photos").await;
                assert!(!h.local("Photos").exists("trip"));
                assert_eq!(h.local("Projects").read("trip/a.jpg"), b"picture");
                move_told(&h, FolderMoveKind::Moved, "trip", 2, ["Photos", "Projects"]).await;
                h.finish().await;
            }
        },
    )
    .await;
}

/// What has no content on this computer cannot move: it returns, and the service is untouched.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moving_items_that_are_not_downloaded_brings_them_back_suite_regular() {
    for service in SERVICES {
        for (case, name, items) in [("file", "loose.pdf.dsync", 1), ("folder", "trip", 2)] {
            let h = Scenario::new("reference-moved")
                .service(service)
                .selected(
                    "a",
                    &[
                        (
                            "Photos",
                            Seed::new()
                                .remote_file("loose.pdf", b"loose")
                                .remote_file("trip/a.jpg", b"a picture")
                                .remote_file("trip/b.jpg", b"b picture"),
                        ),
                        ("Projects", Seed::new().remote_file("plan.txt", b"plan")),
                    ],
                )
                .prepare()
                .await;
            let policy = Default::default();
            let mut request = h.selection("Photos").expect("selected folders");
            request.on_demand = true;
            h.engine
                .configure_selected_folders(request, policy)
                .await
                .unwrap();
            h.converge_all().await;
            let mutations = h.api_mutations("Photos").len();
            let (from, to) = (h.local("Photos"), h.local("Projects"));
            std::fs::rename(from.path(name), to.path(name)).unwrap();
            h.wait_until("the item to return", |_| {
                from.exists(name) && !to.exists(name)
            })
            .await;
            h.converge_all().await;
            no_question(&h, "Photos").await;
            assert_eq!(
                h.api_mutations("Photos").len(),
                mutations,
                "{service:?} {case}: the service must not change"
            );
            move_told(
                &h,
                FolderMoveKind::Returned,
                name,
                items,
                ["Photos", "Projects"],
            )
            .await;
            h.finish().await;
        }
    }
}

/// A deletion is still a deletion, and a copy is no move.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deletions_are_still_asked_about_suite_regular() {
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::deletions_are_still_asked_about_suite_regular"
        ),
        async {
            for count in 1..=5 {
                let h = both(Service::selected(), Mode::Configured, count).await;
                for (index, name) in NAMES[..count].iter().enumerate() {
                    if count > 1 {
                        let copy = h.local(NAMES[(index + 1) % count]).path("copied.txt");
                        std::fs::copy(h.local(name).path("here.txt"), copy).unwrap();
                    }
                }
                h.converge_all().await;
                for name in &NAMES[..count] {
                    h.local(name).trash("here.txt");
                }
                let questions = proposals(&h, NAMES[0], count).await;
                for name in &NAMES[..count] {
                    let path = PathBuf::from(name).join("here.txt");
                    assert!(questions.iter().any(|question| question.path == path));
                    assert!(h.remote_has(name, "here.txt"));
                }
                let account = h.acct(NAMES[0]).account.id.clone();
                let ids = questions.into_iter().map(|question| question.id).collect();
                let answered = h.engine.answer_deletions(account, ids, true).await;
                assert!(answered.unwrap());
                h.converge_all().await;
                for name in &NAMES[..count] {
                    assert!(!h.remote_has(name, "here.txt"));
                }
                assert!(told(&h, NAMES[0]).moves.is_empty());
                h.finish().await;
            }
        },
    )
    .await;
}

/// Removing a folder ends its synchronization and nothing else. What happens to its local copy
/// afterwards never reaches the service, also when the same folder is selected again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removed_folder_is_left_alone_and_returns_as_new_suite_regular() {
    for service in SERVICES {
        for emptied in [false, true] {
            let mut h = both(service, Mode::Configured, 3).await;
            let root = h.remote_root("Projects");
            let kept = h.remote("Projects").tree(&root);
            let old = h.local("Projects");
            h.unselect("Projects");
            h.start("Photos", Mode::Configured).await;
            assert_eq!(told(&h, "Photos").folders.len(), 2);
            assert!(old.exists("here.txt"), "removing deletes nothing");
            if emptied {
                std::fs::remove_dir_all(&old.root).unwrap();
            } else {
                std::fs::remove_file(old.path("here.txt")).unwrap();
            }
            h.local("Photos").write("later.txt", b"later");
            h.converge("Photos").await;
            assert_eq!(h.remote("Projects").tree(&root), kept);
            h.select("Photos", "Projects", &root);
            h.start("Photos", Mode::Configured).await;
            h.converge_all().await;
            no_question(&h, "Photos").await;
            assert_eq!(h.remote("Projects").tree(&root), kept);
            assert_eq!(h.local("Projects").read("here.txt"), b"here Projects");
            assert_eq!(h.local("Photos").read("later.txt"), b"later");
            h.finish().await;
        }
    }
}

/// A folder inside another selected one is a second copy of the same items, as on another
/// computer. Moving between the two copies takes nothing from the service.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_inside_another_is_a_second_copy_suite_regular() {
    for service in SERVICES {
        let mut h = Scenario::new("nested-selection")
            .service(service)
            .selected(
                "a",
                &[(
                    "Photos",
                    Seed::new()
                        .remote_file("Trip/a.jpg", b"a picture")
                        .remote_file("b.jpg", b"b picture"),
                )],
            )
            .prepare()
            .await;
        let inner = h.remote_id("Photos", "Trip");
        h.select("Photos", "Trip", &inner);
        h.start("Photos", Mode::Configured).await;
        h.converge_all().await;
        h.local("Trip").write("a.jpg", b"edited picture");
        h.converge("Trip").await;
        h.converge("Photos").await;
        assert_eq!(h.local("Photos").read("Trip/a.jpg"), b"edited picture");
        let id = h.remote_id("Trip", "a.jpg");
        std::fs::rename(
            h.local("Trip").path("a.jpg"),
            h.local("Photos").path("Trip/a.jpg"),
        )
        .unwrap();
        h.converge_all().await;
        assert!(!h.remote("Trip").is_trashed(&id));
        assert_eq!(h.local("Trip").read("a.jpg"), b"edited picture");
        no_question(&h, "Photos").await;
        h.finish().await;
    }
}

/// A folder that cannot start is reported by name, and the others go on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_that_fails_does_not_hold_the_others_suite_regular() {
    let mut h = Scenario::new("one-folder-missing")
        .selected("a", &folders(3))
        .prepare()
        .await;
    let missing = h.local("Projects").root;
    let aside = missing.with_extension("aside");
    std::fs::rename(&missing, &aside).unwrap();
    let request = h.selection("Photos").unwrap();
    let result = h
        .engine
        .configure_selected_folders(request, Default::default())
        .await
        .unwrap();
    assert_eq!(result.failures.len(), 1);
    assert_eq!(result.failures[0].name, "Projects");
    assert_eq!(
        result.failures[0].error.kind,
        EngineErrorKind::Synchronization(SynchronizationErrorKind::LocalRootUnavailable)
    );
    assert!(!missing.exists(), "a missing folder is never created again");
    for name in ["Photos", "Music"] {
        h.converge(name).await;
    }
    assert!(h.remote_has("Projects", "inside/cloud.txt"));
    std::fs::rename(&aside, &missing).unwrap();
    h.start("Photos", Mode::Configured).await;
    h.converge_all().await;
    h.finish().await;
}

/// Conflicts are listed and solved by the account, wherever they are.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn conflicts_belong_to_the_folder_they_are_in_suite_regular() {
    use crate::conflicts::{ConflictChoice, ResolveConflictRequest};
    let h = both(Service::selected(), Mode::Configured, 3).await;
    let account = h.acct("Photos").account.id.clone();
    for name in ["Projects", "Music"] {
        let id = h.remote_id(name, "here.txt");
        h.remote(name)
            .modify(&id, format!("cloud side {name}").as_bytes());
        h.local(name)
            .write("here.txt", format!("local side {name}").as_bytes());
    }
    for name in ["Projects", "Music"] {
        h.refresh(name).await;
        h.wait_until("the conflict", |h| h.unresolved_conflicts(name).len() == 1)
            .await;
    }
    let mut conflicts = Vec::new();
    for _ in 0..100 {
        conflicts = h.engine.list_conflicts(account.clone()).await.unwrap();
        if conflicts.len() == 2 {
            break;
        }
        tokio::time::sleep(HEARTBEAT).await;
    }
    let music = conflicts
        .iter()
        .find(|c| c.local_path == Some(PathBuf::from("Music/here.txt")))
        .expect("a path inside the account's folder")
        .clone();
    h.engine
        .resolve_conflict(ResolveConflictRequest {
            account_id: account.clone(),
            conflict_id: music.id.clone(),
            expected_revision: music.revision,
            choice: ConflictChoice::KeepLocal,
        })
        .await
        .unwrap();
    h.converge("Music").await;
    h.converge("Photos").await;
    let id = h.remote_id("Music", "here.txt");
    assert_eq!(h.remote("Music").read(&id), b"local side Music");
    assert_eq!(h.unresolved_conflicts("Projects").len(), 1);
    assert_eq!(h.local("Projects").read("here.txt"), b"local side Projects");
    h.finish().await;
}

/// Disconnecting ends every folder and forgets the account, and nothing is deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disconnecting_ends_every_folder_and_keeps_the_files_suite_regular() {
    for count in 1..=5 {
        let mut h = both(Service::selected(), Mode::Configured, count).await;
        let before: Vec<_> = NAMES[..count]
            .iter()
            .map(|name| h.remote(name).tree(&h.remote_root(name)))
            .collect();
        h.reconnect(NAMES[0]).await;
        assert!(h.engine.inner.synchronizations.lock().await.is_empty());
        let account = &h.acct(NAMES[0]).account.id;
        assert!(h.engine.selected_folders(account).is_none());
        for name in &NAMES[..count] {
            assert!(!h.local(name).exists(".drivesync"));
        }
        h.start(NAMES[0], Mode::Configured).await;
        h.converge_all().await;
        for (name, before) in NAMES[..count].iter().zip(before) {
            assert_eq!(h.remote(name).tree(&h.remote_root(name)), before);
            assert_eq!(
                h.local(name).read("here.txt"),
                format!("here {name}").as_bytes()
            );
        }
        no_question(&h, NAMES[0]).await;
        h.finish().await;
    }
}

/// The folders share one sign-in, which is renewed for all of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_folder_uses_the_renewed_sign_in_suite_regular() {
    for service in SERVICES {
        let mut h = Scenario::new("shared-sign-in")
            .service(service)
            .selected("a", &folders(5))
            .prepare()
            .await;
        h.limit_access("Photos", Duration::from_secs(4));
        h.start("Photos", Mode::Configured).await;
        h.converge_all().await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        for name in NAMES {
            h.local(name).write("after.txt", name.as_bytes());
        }
        h.converge_all().await;
        for name in NAMES {
            assert!(h.remote_has(name, "after.txt"));
        }
        h.finish().await;
    }
}

/// The access that one folder renews is unavailable to the others only while it is saved.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_starts_while_another_renews_the_sign_in_suite_regular() {
    for service in SERVICES {
        let mut h = Scenario::new("renewal-at-start")
            .service(service)
            .selected("a", &folders(3))
            .prepare()
            .await;
        h.vault.delay_saving(Duration::from_millis(700));
        h.vault.expire();
        h.start("Photos", Mode::Configured).await;
        h.converge_all().await;
        h.finish().await;
    }
}

/// A folder of the user, anywhere on the computer, that already has files. What only it has is
/// new, what both sides have alike is recognized, and different content is for the user to
/// decide. Nothing that was there is lost or replaced.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_that_already_has_files_keeps_them_all_suite_regular() {
    use crate::conflicts::{ConflictChoice, ResolveConflictRequest};
    let seed = Seed::new()
        .local_file("only here.txt", b"new to the cloud")
        .local_file("album/only here.jpg", b"new inside")
        .local_file("same.txt", b"alike")
        .remote_file("same.txt", b"alike")
        .local_file("album/same.jpg", b"alike inside")
        .remote_file("album/same.jpg", b"alike inside")
        .local_file("differs.txt", b"from the computer")
        .remote_file("differs.txt", b"from the cloud")
        .remote_file("only there.txt", b"new to the computer");
    for service in SERVICES {
        for demanded in [false, true] {
            let mut h = Scenario::new("selected-with-files")
                .service(service)
                .selected("a", &[("Photos", seed.clone()), ("Music", Seed::new())])
                .apart("Photos")
                .prepare()
                .await;
            let photos = h.local("Photos");
            assert!(!photos
                .root
                .starts_with(h.local("Music").root.parent().unwrap()));
            let before: Vec<_> = ["same.txt", "album/same.jpg"]
                .map(|name| (h.remote_id("Photos", name), photos.inode(name)))
                .into();
            if demanded {
                let mut request = h.selection("Photos").unwrap();
                request.on_demand = true;
                let started = h
                    .engine
                    .configure_selected_folders(request, Default::default());
                assert!(started.await.unwrap().failures.is_empty());
            } else {
                h.start("Photos", Mode::Configured).await;
            }
            h.wait_until("the new files and the conflict", |h| {
                h.remote_has("Photos", "only here.txt")
                    && h.remote_has("Photos", "album/only here.jpg")
                    && photos.exists(if demanded {
                        "only there.txt.dsync"
                    } else {
                        "only there.txt"
                    })
                    && h.unresolved_conflicts("Photos").len() == 1
            })
            .await;
            tokio::time::sleep(Duration::from_secs(1)).await;
            let account = h.acct("Photos").account.id.clone();
            let conflicts = h.engine.list_conflicts(account.clone()).await.unwrap();
            assert_eq!(conflicts.len(), 1, "{conflicts:?}");
            let path = Some(PathBuf::from("Photos/differs.txt"));
            assert_eq!(conflicts[0].local_path, path);
            let differs = h.remote_id("Photos", "differs.txt");
            assert_eq!(photos.read("differs.txt"), b"from the computer");
            assert_eq!(h.remote("Photos").read(&differs), b"from the cloud");
            for (name, content) in [
                ("only here.txt", &b"new to the cloud"[..]),
                ("album/only here.jpg", b"new inside"),
                ("same.txt", b"alike"),
                ("album/same.jpg", b"alike inside"),
            ] {
                assert_eq!(photos.read(name), content);
                let id = h.remote_id("Photos", name);
                assert_eq!(h.remote("Photos").read(&id), content);
            }
            let after: Vec<_> = ["same.txt", "album/same.jpg"]
                .map(|name| (h.remote_id("Photos", name), photos.inode(name)))
                .into();
            assert_eq!(before, after, "what was alike is not sent or replaced");
            h.engine
                .resolve_conflict(ResolveConflictRequest {
                    account_id: account,
                    conflict_id: conflicts[0].id.clone(),
                    expected_revision: conflicts[0].revision,
                    choice: ConflictChoice::KeepLocal,
                })
                .await
                .unwrap();
            h.wait_until("the choice to be applied", |h| {
                h.remote("Photos")
                    .read(&h.remote_id("Photos", "differs.txt"))
                    == b"from the computer"
            })
            .await;
            h.converge_all().await;
            no_question(&h, "Photos").await;
            // The account names items by the folder, and the full path leads there too.
            let states = h
                .engine
                .selected_folders(&h.acct("Photos").account.id)
                .unwrap();
            assert_eq!(states.folders[0].local_root, photos.root);
            h.finish().await;
        }
    }
}
