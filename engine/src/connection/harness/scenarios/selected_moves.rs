//! Moving between the selected folders of an account when something else happens meanwhile.
use super::super::{local::Local, *};
use super::preferences::proposals;
use crate::{placeholder::Placeholder, FolderMoveKind, SynchronizationPreferences};

const SERVICES: [Service; 3] = [Service::Google, Service::Dropbox, Service::OneDrive];
const NAMES: [&str; 3] = ["Photos", "Projects", "Music"];

fn seeds() -> [(&'static str, Seed); 3] {
    [
        (
            "Photos",
            Seed::new()
                .remote_file("here.txt", b"kept")
                .remote_file("trip/a.jpg", b"a picture")
                .remote_file("trip/b.jpg", b"b picture"),
        ),
        ("Projects", Seed::new().remote_file("plan.txt", b"plan")),
        ("Music", Seed::new()),
    ]
}

async fn synchronized(service: Service, mode: Mode) -> Harness {
    let h = Scenario::new("selected-moves")
        .service(service)
        .selected("a", &seeds())
        .launch(mode)
        .await;
    h.converge_all().await;
    h
}

/// Every folder shows references until a file is opened, with the usual preferences.
async fn on_demand(service: Service, folders: &[(&str, Seed)]) -> Harness {
    let h = Scenario::new("selected-moves-on-demand")
        .service(service)
        .selected("a", folders)
        .prepare()
        .await;
    demand(&h, folders[0].0).await;
    h.converge_all().await;
    h
}

async fn demand(h: &Harness, label: &str) {
    let mut request = h.selection(label).unwrap();
    request.on_demand = true;
    let started = h
        .engine
        .configure_selected_folders(request, SynchronizationPreferences::default());
    assert!(started.await.unwrap().failures.is_empty());
}

fn rename(from: (&Local, &str), to: (&Local, &str)) {
    std::fs::rename(from.0.path(from.1), to.0.path(to.1)).unwrap();
}

async fn no_question(h: &Harness) {
    let account = h.acct("Photos").account.id.clone();
    let questions = h.engine.pending_deletions(account).await.unwrap();
    assert!(questions.is_empty(), "{questions:?}");
}

fn moves(h: &Harness) -> Vec<crate::FolderMove> {
    h.engine
        .selected_folders(&h.acct("Photos").account.id)
        .unwrap()
        .moves
}

/// Files of the service with `content`, in any of the folders.
fn holders(h: &Harness, name: &str, content: &[u8]) -> Vec<&'static str> {
    NAMES
        .into_iter()
        .filter(|label| {
            let remote = h.remote(label);
            let index = remote.index(&h.remote_root(label));
            let found = index.iter().find(|(path, _)| path == name);
            found.is_some_and(|(_, id)| remote.read(id) == content)
        })
        .collect()
}

async fn settled_in(h: &Harness, name: &str, content: &[u8], label: &str) {
    h.wait_until("the file to be only in its last place", |h| {
        holders(h, name, content) == [label]
    })
    .await;
    h.converge_all().await;
    assert_eq!(holders(h, name, content), [label]);
    for other in NAMES {
        assert_eq!(h.local(other).exists(name), other == label, "{other}");
    }
    assert_eq!(h.local(label).read(name), content);
    no_question(h).await;
}

/// Nobody waits for DriveSync between saving and moving. Only the last place counts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quick_moves_end_in_the_last_place_suite_regular() {
    for service in SERVICES {
        for pause in [0, 150, 900] {
            let pause = Duration::from_millis(pause);
            let h = synchronized(service, Mode::Configured).await;
            let [photos, projects, music] = NAMES.map(|name| h.local(name));
            photos.write("saved.txt", b"saved and moved");
            tokio::time::sleep(pause).await;
            rename((&photos, "saved.txt"), (&projects, "saved.txt"));
            settled_in(&h, "saved.txt", b"saved and moved", "Projects").await;

            rename((&photos, "here.txt"), (&projects, "here.txt"));
            tokio::time::sleep(pause).await;
            rename((&projects, "here.txt"), (&photos, "here.txt"));
            settled_in(&h, "here.txt", b"kept", "Photos").await;

            for (from, to) in [(&photos, &projects), (&projects, &music)] {
                rename((from, "here.txt"), (to, "here.txt"));
                tokio::time::sleep(pause).await;
            }
            settled_in(&h, "here.txt", b"kept", "Music").await;
            h.finish().await;
        }
    }
}

/// A move without a connection, or with a refused upload, never costs the copy in the service.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_old_copy_stays_until_the_new_one_is_safe_suite_regular() {
    for service in SERVICES {
        for confirm_deletions in [true, false] {
            let mode = Mode::Policy(SynchronizationPreferences {
                confirm_deletions,
                ..Default::default()
            });
            let h = synchronized(service, mode).await;
            h.set_unavailable("Photos", true);
            rename(
                (&h.local("Photos"), "here.txt"),
                (&h.local("Projects"), "here.txt"),
            );
            tokio::time::sleep(Duration::from_secs(2)).await;
            assert_eq!(holders(&h, "here.txt", b"kept"), ["Photos"]);
            h.set_unavailable("Photos", false);
            settled_in(&h, "here.txt", b"kept", "Projects").await;

            for endpoint in [
                Endpoint::Create,
                Endpoint::UploadStart,
                Endpoint::UploadChunk,
            ] {
                h.inject("Photos", endpoint, Fault::Status(500), None);
            }
            let old = h.remote_id("Projects", "here.txt");
            rename(
                (&h.local("Projects"), "here.txt"),
                (&h.local("Music"), "here.txt"),
            );
            tokio::time::sleep(Duration::from_secs(3)).await;
            assert!(!h.remote("Projects").is_trashed(&old), "{service:?}");
            h.clear_faults();
            settled_in(&h, "here.txt", b"kept", "Music").await;
            h.finish().await;
        }
    }
}

/// The computer may turn off at any point of a move.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_interrupted_move_is_finished_afterwards_suite_regular() {
    for service in SERVICES {
        for held in [None, Some(Endpoint::UploadStart), Some(Endpoint::Update)] {
            let mut h = synchronized(service, Mode::Configured).await;
            let gate = Gate::new();
            if let Some(endpoint) = held {
                h.inject("Photos", endpoint, Fault::Hold(gate.clone()), Some(1));
            }
            rename((&h.local("Photos"), "trip"), (&h.local("Projects"), "trip"));
            if held.is_some() {
                let _ = tokio::time::timeout(Duration::from_secs(5), gate.held()).await;
            }
            h.crash_engine().await;
            gate.release();
            h.clear_faults();
            for file in ["trip/a.jpg", "trip/b.jpg"] {
                assert!(h.remote_has("Photos", file) || h.remote_has("Projects", file));
            }
            h.start("Photos", Mode::Configured).await;
            h.wait_until("the move to end", |h| !h.remote_has("Photos", "trip"))
                .await;
            settled_in(&h, "trip/a.jpg", b"a picture", "Projects").await;
            settled_in(&h, "trip/b.jpg", b"b picture", "Projects").await;
            h.finish().await;
        }
    }
}

/// A deletion found by the first folder that opens still waits for the ones that open later.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deletion_made_while_closed_is_not_held_suite_regular() {
    for service in SERVICES {
        for _ in 0..3 {
            let mode = Mode::Policy(SynchronizationPreferences {
                confirm_deletions: false,
                ..Default::default()
            });
            let mut h = synchronized(service, mode).await;
            h.crash_engine().await;
            std::fs::remove_file(h.local("Photos").path("here.txt")).unwrap();
            rename((&h.local("Photos"), "trip"), (&h.local("Music"), "trip"));
            h.start("Photos", mode).await;
            settled_in(&h, "trip/a.jpg", b"a picture", "Music").await;
            h.wait_until("the deletion", |h| !h.remote_has("Photos", "here.txt"))
                .await;
            h.converge_all().await;
            h.finish().await;
        }
    }
}

/// Once a move ended, whatever comes back to the first folder is new there. It may have another
/// name, another place or other content, and none of that is a conflict with the old copy.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_comes_back_changed_is_not_a_conflict_suite_regular() {
    for service in SERVICES {
        for closed in [false, true] {
            let mut h = synchronized(service, Mode::Configured).await;
            let [photos, projects, music] = NAMES.map(|name| h.local(name));
            for (from, to, name) in [
                (&photos, &projects, "here.txt"),
                (&projects, &music, "plan.txt"),
                (&photos, &music, "trip"),
            ] {
                rename((from, name), (to, name));
            }
            settled_in(&h, "here.txt", b"kept", "Projects").await;
            settled_in(&h, "plan.txt", b"plan", "Music").await;
            settled_in(&h, "trip/b.jpg", b"b picture", "Music").await;

            if closed {
                h.crash_engine().await;
            }
            // Something else already took the place that the folder had.
            photos.write("trip/new.txt", b"new trip");
            rename((&projects, "here.txt"), (&photos, "renamed.txt"));
            music.write("plan.txt", b"plan with changes");
            rename((&music, "plan.txt"), (&projects, "plan.txt"));
            rename((&music, "trip"), (&photos, "old trip"));
            if closed {
                h.start("Photos", Mode::Configured).await;
            }
            settled_in(&h, "renamed.txt", b"kept", "Photos").await;
            settled_in(&h, "plan.txt", b"plan with changes", "Projects").await;
            settled_in(&h, "old trip/a.jpg", b"a picture", "Photos").await;
            settled_in(&h, "old trip/b.jpg", b"b picture", "Photos").await;
            settled_in(&h, "trip/new.txt", b"new trip", "Photos").await;
            for label in NAMES {
                assert!(h.unresolved_conflicts(label).is_empty(), "{label}");
            }
            h.finish().await;
        }
    }
}

/// The new place may already have another file with that name in the service.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_name_in_use_in_the_new_place_loses_nothing_suite_regular() {
    for service in SERVICES {
        let h = synchronized(service, Mode::Configured).await;
        h.remote("Projects")
            .create_file(&h.remote_root("Projects"), "here.txt", b"another");
        rename(
            (&h.local("Photos"), "here.txt"),
            (&h.local("Projects"), "here.txt"),
        );
        h.refresh("Projects").await;
        let everywhere = |h: &Harness, content: &[u8]| {
            NAMES.iter().any(|name| {
                let local = h.local(name);
                local
                    .tree()
                    .iter()
                    .any(|entry| !entry.directory && local.read(&entry.path) == content)
            }) || !holders(h, "here.txt", content).is_empty()
        };
        for _ in 0..40 {
            assert!(everywhere(&h, b"kept") && everywhere(&h, b"another"));
            tokio::time::sleep(HEARTBEAT).await;
        }
        h.wait_until("a conflict or both files", |h| {
            !h.unresolved_conflicts("Projects").is_empty()
                || (everywhere(h, b"kept") && everywhere(h, b"another"))
        })
        .await;
        assert!(holders(&h, "here.txt", b"another") == ["Projects"]);
    }
}

/// Outside of every selected folder there is nowhere to follow the file to.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moving_out_of_every_folder_is_a_deletion_suite_regular() {
    for service in SERVICES {
        let h = synchronized(service, Mode::Configured).await;
        // Beside the folders, in the folder of the account, nothing is synchronized either.
        let account = h.local("Photos").root.parent().unwrap().to_owned();
        std::fs::write(account.join("loose.txt"), b"loose").unwrap();
        std::fs::rename(h.local("Photos").path("here.txt"), account.join("here.txt")).unwrap();
        let questions = proposals(&h, "Photos", 1).await;
        assert_eq!(questions[0].path, PathBuf::from("Photos/here.txt"));
        assert!(h.remote_has("Photos", "here.txt"));
        assert!(moves(&h).is_empty());
        let answer = h.engine.answer_deletions(
            h.acct("Photos").account.id.clone(),
            questions.into_iter().map(|question| question.id).collect(),
            true,
        );
        assert!(answer.await.unwrap());
        h.converge_all().await;
        assert!(!h.remote_has("Photos", "here.txt"));
        assert_eq!(std::fs::read(account.join("here.txt")).unwrap(), b"kept");
        assert_eq!(std::fs::read(account.join("loose.txt")).unwrap(), b"loose");
        h.finish().await;
    }
}

/// What was downloaded moves and what was not goes back, in one notice of each kind.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_partly_downloaded_folder_is_split_suite_regular() {
    for service in SERVICES {
        let h = on_demand(service, &seeds()).await;
        let (photos, projects) = (h.local("Photos"), h.local("Projects"));
        h.engine
            .materialize_path(photos.path("trip/a.jpg.dsync"))
            .await
            .unwrap();
        h.converge_all().await;
        rename((&photos, "trip"), (&projects, "trip"));
        h.wait_until("both parts in their places", |h| {
            photos.exists("trip/b.jpg.dsync")
                && !projects.exists("trip/b.jpg.dsync")
                && h.remote_has("Projects", "trip/a.jpg")
                && !h.remote_has("Photos", "trip/a.jpg")
        })
        .await;
        h.converge_all().await;
        no_question(&h).await;
        assert!(h.remote_has("Photos", "trip/b.jpg"));
        assert!(!h.remote_has("Projects", "trip/b.jpg"));
        assert_eq!(projects.read("trip/a.jpg"), b"a picture");
        let opened = h
            .engine
            .materialize_path(photos.path("trip/b.jpg.dsync"))
            .await;
        assert_eq!(std::fs::read(opened.unwrap()).unwrap(), b"b picture");
        let told = moves(&h);
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0].kind, FolderMoveKind::Returned);
        assert_eq!((told[0].name.as_str(), told[0].items), ("trip", 1));
        h.converge_all().await;
        h.finish().await;
    }
}

/// A reference returns without the service, moves normally once downloaded, and gives way to a
/// file that took its name.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn references_go_back_offline_and_never_replace_a_file_suite_regular() {
    for service in SERVICES {
        let h = on_demand(service, &seeds()).await;
        let (photos, projects) = (h.local("Photos"), h.local("Projects"));
        let reference = "here.txt.dsync";
        h.set_unavailable("Photos", true);
        rename((&photos, reference), (&projects, reference));
        h.wait_until("the reference to return", |_| {
            photos.exists(reference) && !projects.exists(reference)
        })
        .await;
        h.set_unavailable("Photos", false);
        h.converge_all().await;

        // Something else already has the name when the reference would return.
        rename((&photos, reference), (&projects, reference));
        photos.write(reference, b"not a reference");
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(photos.read(reference), b"not a reference");
        assert!(Placeholder::decode(&projects.read(reference)).is_ok());
        let id = h.remote_id("Photos", "here.txt");
        assert!(!h.remote("Photos").is_trashed(&id));
        photos.remove(reference);
        h.wait_until("the reference to return once the name is free", |_| {
            photos.exists(reference) && !projects.exists(reference)
        })
        .await;
        h.converge_all().await;
        no_question(&h).await;

        let opened = h.engine.materialize_path(photos.path(reference)).await;
        assert_eq!(opened.unwrap(), photos.path("here.txt"));
        h.converge_all().await;
        rename((&photos, "here.txt"), (&projects, "here.txt"));
        h.wait_until("the downloaded file to move", |h| {
            holders(h, "here.txt", b"kept") == ["Projects"]
        })
        .await;
        h.converge_all().await;
        no_question(&h).await;
        assert_eq!(projects.read("here.txt"), b"kept");
        h.finish().await;
    }
}

/// Moved in the service, a file that is not downloaded is a reference in its new folder.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reference_follows_the_service_and_opens_suite_regular() {
    for service in SERVICES {
        let h = on_demand(service, &seeds()).await;
        let (photos, projects) = (h.local("Photos"), h.local("Projects"));
        let id = h.remote_id("Photos", "here.txt");
        h.remote("Photos").move_to(&id, &h.remote_root("Projects"));
        h.refresh("Photos").await;
        h.refresh("Projects").await;
        h.wait_until("the reference to be in the new folder", |_| {
            !photos.exists("here.txt.dsync") && projects.exists("here.txt.dsync")
        })
        .await;
        h.converge_all().await;
        no_question(&h).await;
        let opened = h
            .engine
            .materialize_path(projects.path("here.txt.dsync"))
            .await;
        assert_eq!(std::fs::read(opened.unwrap()).unwrap(), b"kept");
        h.converge_all().await;
        h.finish().await;
    }
}

/// A document of the service has no content to move, in any mode.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn documents_of_the_service_go_back_suite_regular() {
    let folders = [
        (
            "Photos",
            Seed::new().native_file("Notes", "application/vnd.google-apps.document"),
        ),
        ("Projects", Seed::new()),
        ("Music", Seed::new()),
    ];
    for demanded in [false, true] {
        let h = if demanded {
            on_demand(Service::Google, &folders).await
        } else {
            let h = Scenario::new("selected-moves-documents")
                .selected("a", &folders)
                .launch(Mode::Configured)
                .await;
            h.converge_all().await;
            h
        };
        let (photos, projects) = (h.local("Photos"), h.local("Projects"));
        let before = photos.read("Notes.dsgdoc");
        let mutations = h.api_mutations("Photos").len();
        rename((&photos, "Notes.dsgdoc"), (&projects, "Notes.dsgdoc"));
        h.wait_until("the document to return", |_| {
            photos.exists("Notes.dsgdoc") && !projects.exists("Notes.dsgdoc")
        })
        .await;
        h.converge_all().await;
        no_question(&h).await;
        assert_eq!(photos.read("Notes.dsgdoc"), before);
        assert_eq!(h.api_mutations("Photos").len(), mutations);
        h.finish().await;
    }
}

/// A file that is being downloaded ends in one of the two folders, complete.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moving_during_the_download_loses_nothing_suite_regular() {
    for service in SERVICES {
        let h = on_demand(service, &seeds()).await;
        let (photos, projects) = (h.local("Photos"), h.local("Projects"));
        let id = h.remote_id("Photos", "here.txt");
        let gate = Gate::new();
        h.inject_for(
            "Photos",
            Endpoint::Download,
            &id,
            Fault::Hold(gate.clone()),
            Some(1),
        );
        let (engine, path) = (h.engine.clone(), photos.path("here.txt.dsync"));
        let request = tokio::spawn(async move { engine.materialize_path(path).await });
        h.wait_gate(&gate).await;
        rename((&photos, "here.txt.dsync"), (&projects, "here.txt.dsync"));
        gate.release();
        let _ = tokio::time::timeout(Duration::from_secs(20), request).await;
        // A download that lost its place may leave its hidden partial file, as in a single folder.
        h.wait_until("both folders to be synchronized", |h| {
            let account = h.view("Photos").unwrap();
            account.state.convergence == Convergence::Confirmed
                && holders(h, "here.txt", b"kept").len() == 1
                && (photos.exists("here.txt.dsync") || projects.exists("here.txt"))
        })
        .await;
        no_question(&h).await;
        assert_eq!(holders(&h, "here.txt", b"kept").len(), 1, "{service:?}");
        let places = [&photos, &projects]
            .iter()
            .filter(|local| local.exists("here.txt") || local.exists("here.txt.dsync"))
            .count();
        assert_eq!(places, 1, "{service:?}");
        h.finish().await;
    }
}

/// Two copies of one folder behave as two computers: both edits survive, and a deletion in one
/// of them reaches the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn both_copies_of_a_nested_folder_agree_suite_regular() {
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::both_copies_of_a_nested_folder_agree_suite_regular"
        ),
        async {
            for service in SERVICES {
                let mut h = Scenario::new("nested-agreement")
                    .service(service)
                    .selected("a", &seeds())
                    .prepare()
                    .await;
                let inner = h.remote_id("Photos", "trip");
                h.select("Photos", "trip", &inner);
                h.start("Photos", Mode::Configured).await;
                h.converge_all().await;
                let (outer, inner) = (h.local("Photos"), h.local("trip"));
                outer.write("trip/a.jpg", b"edited outside");
                inner.write("a.jpg", b"edited inside");
                h.wait_until("the second edit to be a conflict", |h| {
                    !h.unresolved_conflicts("Photos").is_empty()
                        || !h.unresolved_conflicts("trip").is_empty()
                })
                .await;
                let kept = [outer.read("trip/a.jpg"), inner.read("a.jpg")];
                for edit in [&b"edited outside"[..], b"edited inside"] {
                    assert!(kept.iter().any(|copy| copy == edit), "{service:?}");
                }
                let id = h.remote_id("trip", "b.jpg");
                inner.trash("b.jpg");
                let questions = proposals(&h, "Photos", 1).await;
                let account = h.acct("Photos").account.id.clone();
                let ids = questions.into_iter().map(|question| question.id).collect();
                assert!(h
                    .engine
                    .answer_deletions(account.clone(), ids, true)
                    .await
                    .unwrap());
                h.wait_until("the item to be in the trash", |h| {
                    h.remote("trip").is_trashed(&id)
                })
                .await;
                h.refresh("Photos").await;
                let questions = proposals(&h, "Photos", 1).await;
                assert_eq!(questions[0].path, PathBuf::from("Photos/trip/b.jpg"));
                let ids = questions.into_iter().map(|question| question.id).collect();
                assert!(h.engine.answer_deletions(account, ids, true).await.unwrap());
                h.wait_until("the other copy to leave", |_| !outer.exists("trip/b.jpg"))
                    .await;
                assert!(moves(&h).is_empty());
            }
        },
    )
    .await;
}

/// A selected folder that is deleted in the service stops alone, and removing it from the list
/// solves it. Pausing and preferences reach every folder.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deleted_folder_stops_alone_and_the_account_acts_as_one_suite_regular() {
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::a_deleted_folder_stops_alone_and_the_account_acts_as_one_suite_regular"
        ),
        async {
            for service in SERVICES {
                let mut h = synchronized(service, Mode::Configured).await;
                h.engine.set_automatic_pause(Some(crate::AutomaticPause {
                    reason: crate::PauseReason::MeteredNetwork,
                    allow_explicit_downloads: true,
                }));
                h.wait_until("every folder to pause", |h| {
                    NAMES
                        .iter()
                        .all(|name| h.view(name).unwrap().state.paused.is_some())
                })
                .await;
                for name in NAMES {
                    h.local(name).write("paused.txt", name.as_bytes());
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
                assert!(NAMES.iter().all(|name| !h.remote_has(name, "paused.txt")));
                h.engine.set_automatic_pause(None);
                h.converge_all().await;
                assert!(NAMES.iter().all(|name| h.remote_has(name, "paused.txt")));

                h.start(
                    "Photos",
                    Mode::Policy(SynchronizationPreferences {
                        confirm_deletions: false,
                        ..Default::default()
                    }),
                )
                .await;
                h.converge_all().await;
                for name in NAMES {
                    h.local(name).trash("paused.txt");
                }
                h.wait_until("no folder to ask", |h| {
                    NAMES.iter().all(|name| !h.remote_has(name, "paused.txt"))
                })
                .await;
                h.converge_all().await;

                let root = h.remote_root("Projects");
                h.remote("Projects").trash(&root);
                h.refresh("Projects").await;
                for name in ["Photos", "Music"] {
                    h.local(name).write("later.txt", b"later");
                    h.converge(name).await;
                    assert!(h.remote_has(name, "later.txt"));
                }
                h.wait_until("the deleted folder to need attention", |h| {
                    h.view("Projects").is_none_or(|view| {
                        view.state.convergence != crate::sync_view::Convergence::Confirmed
                    })
                })
                .await;
                // Its silence does not hold what is deleted in the others.
                h.local("Photos").trash("here.txt");
                h.remote("Photos")
                    .trash(&h.remote_id("Photos", "trip/a.jpg"));
                h.refresh("Photos").await;
                h.wait_until("the other deletions", |h| {
                    !h.remote_has("Photos", "here.txt") && !h.local("Photos").exists("trip/a.jpg")
                })
                .await;
                assert_eq!(h.local("Projects").read("plan.txt"), b"plan");
                h.unselect("Projects");
                h.start("Photos", Mode::Configured).await;
                for name in ["Photos", "Music"] {
                    h.converge(name).await;
                }
                assert_eq!(h.local("Projects").read("plan.txt"), b"plan");
                h.finish().await;
            }
        },
    )
    .await;
}

/// Moves as a file manager does between file systems: a copy, and then the original goes away.
fn carry(from: (&Local, &str), to: (&Local, &str)) {
    let (source, target) = (from.0.path(from.1), to.0.path(to.1));
    assert!(
        std::fs::rename(&source, &target).is_err(),
        "one file system"
    );
    if source.is_dir() {
        std::fs::create_dir(&target).unwrap();
        for entry in std::fs::read_dir(&source).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(entry.path(), target.join(entry.file_name())).unwrap();
        }
        std::fs::remove_dir_all(&source).unwrap();
    } else {
        std::fs::copy(&source, &target).unwrap();
        std::fs::remove_file(&source).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn references_also_go_back_to_another_file_system_suite_regular() {
    for service in SERVICES {
        let h = Scenario::new("selected-moves-apart")
            .service(service)
            .selected("a", &seeds())
            .apart("Photos")
            .prepare()
            .await;
        demand(&h, "Photos").await;
        h.converge_all().await;
        let (photos, projects) = (h.local("Photos"), h.local("Projects"));
        for name in ["here.txt.dsync", "trip"] {
            carry((&photos, name), (&projects, name));
            h.wait_until("the references to return", |_| {
                photos.exists(name) && !projects.exists(name)
            })
            .await;
            h.converge_all().await;
            no_question(&h).await;
        }
        carry((&projects, "plan.txt.dsync"), (&photos, "plan.txt.dsync"));
        h.wait_until("the reference to return", |_| {
            projects.exists("plan.txt.dsync") && !photos.exists("plan.txt.dsync")
        })
        .await;
        h.converge_all().await;
        no_question(&h).await;
        for name in ["here.txt.dsync", "trip/a.jpg.dsync"] {
            let opened = h.engine.materialize_path(photos.path(name)).await;
            assert!(opened.unwrap().exists());
        }
        h.finish().await;
    }
}
