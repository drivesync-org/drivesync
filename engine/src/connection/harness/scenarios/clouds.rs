//! Behavior only the services without revision numbers, reserved identities or
//! case-sensitive names have. Every other scenario also runs against them, see
//! `DRIVESYNC_HARNESS_PROVIDER`.
use super::{super::*, bytes};
use drive::Mutation;

const CLOUDS: [Service; 2] = [Service::Dropbox, Service::OneDrive];

/// More than one page of any listing of the simulated services.
const MANY: usize = 60;
/// Three or more parts of a file in both services.
const LARGE: usize = 800_000;

fn creates(h: &Harness) -> usize {
    h.api_mutations("a")
        .iter()
        .filter(|mutation| matches!(mutation, Mutation::Create { .. }))
        .count()
}

/// Makes the Engine forget what it had observed, as a crash before the next checkpoint does.
fn forget_observations(h: &Harness) {
    use sha2::{Digest, Sha256};
    let path = h.engine.inner.synchronization_directory.join(format!(
        "{:x}.sqlite3",
        Sha256::digest(h.acct("a").connection().0.as_bytes())
    ));
    let removed = rusqlite::Connection::open(path)
        .unwrap()
        .execute("DELETE FROM inventory_remote_checkpoints", [])
        .unwrap();
    assert_eq!(removed, 1, "the established account had a checkpoint");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn cloud_trees_converge_both_ways_across_pages_suite_regular() {
    for service in CLOUDS {
        let mut seed = Seed::new().local_file("local/deep/ação.txt", b"from here");
        for index in 0..MANY {
            seed = seed.remote_file(&format!("remote/{index:03}.txt"), &[index as u8; 9]);
        }
        let h = Scenario::new("cloud-pages")
            .service(service)
            .concurrency(4)
            .account("a", seed)
            .launch(Mode::Plain)
            .await;
        h.converge("a").await;
        assert_eq!(h.local("a").read("remote/059.txt"), [59; 9]);

        // One folder change stands for all of its contents.
        let moved = h.remote_id("a", "remote");
        let inside = h.remote_id("a", "remote/007.txt");
        let downloads = h.requests("a", Endpoint::Download);
        h.remote("a").rename(&moved, "renamed");
        h.remote("a").move_to(&moved, &h.remote_id("a", "local"));
        h.converge("a").await;
        assert_eq!(h.local("a").read("local/renamed/007.txt"), [7; 9]);
        h.local("a").rename("local/renamed", "back");
        h.converge("a").await;
        assert_eq!(h.remote_id("a", "back/007.txt"), inside);
        assert_eq!(h.requests("a", Endpoint::Download), downloads);
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn an_expired_cloud_cursor_lists_again_without_repeating_transfers_suite_regular() {
    for service in CLOUDS {
        let h = Scenario::new("cloud-cursor")
            .service(service)
            .account(
                "a",
                Seed::new()
                    .remote_file("kept.txt", b"kept")
                    .remote_file("folder/edited.txt", b"one"),
            )
            .launch(Mode::Plain)
            .await;
        h.converge("a").await;
        let (lists, downloads) = (
            h.requests("a", Endpoint::List),
            h.requests("a", Endpoint::Download),
        );
        h.remote("a").expire_cursors();
        h.remote("a")
            .modify(&h.remote_id("a", "folder/edited.txt"), b"two");
        h.converge("a").await;
        assert_eq!(h.local("a").read("folder/edited.txt"), b"two");
        assert!(h.requests("a", Endpoint::List) > lists);
        assert_eq!(h.requests("a", Endpoint::Download), downloads + 1);
        assert!(h.api_mutations("a").is_empty());
        h.finish().await;
    }
}

/// OneDrive reports the root with every change and counts in it an item that it never lists.
/// Neither that nor what changes outside the synchronized folder needs another listing.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_cloud_change_does_not_list_the_account_again_suite_regular() {
    for (service, part) in CLOUDS.into_iter().flat_map(|s| [(s, false), (s, true)]) {
        let mut h = Scenario::new("cloud-root-reported")
            .service(service)
            .account(
                "a",
                Seed::new()
                    .remote_file("folder/first.txt", b"first")
                    .remote_file("other/kept.txt", b"kept"),
            )
            .prepare()
            .await;
        let other = h.remote_id("a", "other");
        if part {
            let folder = h.remote_id("a", "folder");
            h.set_remote_root("a", &folder);
        }
        h.start("a", Mode::Plain).await;
        h.converge("a").await;
        let lists = h.requests("a", Endpoint::List);
        h.remote("a").create_file(&other, "outside.txt", b"outside");
        h.remote("a")
            .create_file(&h.remote_root("a"), "second.txt", b"second");
        h.converge("a").await;
        assert_eq!(h.local("a").read("second.txt"), b"second");
        assert_eq!(h.requests("a", Endpoint::List), lists);
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn lost_cloud_observations_are_not_mistaken_for_remote_edits_suite_regular() {
    for service in CLOUDS {
        let mut h = Scenario::new("cloud-forgotten")
            .service(service)
            .account(
                "a",
                Seed::new()
                    .remote_file("edited.txt", b"before")
                    .remote_file("same.txt", b"same"),
            )
            .launch(Mode::Plain)
            .await;
        h.converge("a").await;
        let id = h.remote_id("a", "edited.txt");
        h.stop("a").await;
        forget_observations(&h);
        h.local("a").write("edited.txt", b"after, only here");
        h.restart_engine().await;
        h.start("a", Mode::Plain).await;
        h.converge("a").await;
        assert!(h.unresolved_conflicts("a").is_empty());
        assert_eq!(h.remote("a").read(&id), b"after, only here");
        assert_eq!(h.requests("a", Endpoint::Download), 2);
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn an_expired_cloud_upload_starts_again_after_a_crash_suite_extended() {
    for service in CLOUDS {
        let content = bytes(31, LARGE);
        let mut h = Scenario::new("cloud-upload-expired")
            .service(service)
            .account("a", Seed::new().local_file("large.bin", &content))
            .prepare()
            .await;
        let gate = Gate::new();
        h.inject(
            "a",
            Endpoint::UploadChunk,
            Fault::HoldAfterApply(gate.clone()),
            Some(1),
        );
        h.start("a", Mode::Plain).await;
        h.wait_gate(&gate).await;
        h.crash_engine().await;
        h.remote("a").expire_uploads();
        gate.release();
        h.converge("a").await;
        assert_eq!(h.remote("a").read(&h.remote_id("a", "large.bin")), content);
        assert_eq!(creates(&h), 1);
        h.finish().await;
    }
}

/// OneDrive takes the name of a new file with an empty one as soon as its upload starts. That
/// file stays when the upload is interrupted, and must not keep the content from arriving.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn the_empty_file_of_an_interrupted_upload_receives_its_content_suite_regular() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Interruption {
        StartUnanswered,
        PartRefused,
        PartLost,
        Crash,
        CrashAndExpired,
        /// The last read of the account, with the empty file in it, comes before the recovery.
        CrashAndListed,
    }
    use Interruption::*;
    for size in [101, LARGE] {
        for interruption in [
            StartUnanswered,
            PartRefused,
            PartLost,
            Crash,
            CrashAndExpired,
            CrashAndListed,
        ] {
            let content = bytes(37, size);
            let mut h = Scenario::new("onedrive-reserved-name")
                .service(Service::OneDrive)
                .account(
                    "a",
                    Seed::new()
                        .local_file("d/doc.txt", &content)
                        .remote_file("beside.txt", b"content"),
                )
                .prepare()
                .await;
            let gate = Gate::new();
            let (endpoint, fault) = match interruption {
                StartUnanswered => (Endpoint::UploadStart, Fault::DropAfterApply),
                PartRefused => (Endpoint::UploadChunk, Fault::Status(403)),
                PartLost => (Endpoint::UploadChunk, Fault::Drop),
                _ => (Endpoint::UploadChunk, Fault::Hold(gate.clone())),
            };
            h.inject("a", endpoint, fault, Some(1));
            h.start("a", Mode::Plain).await;
            if matches!(interruption, Crash | CrashAndExpired | CrashAndListed) {
                h.wait_gate(&gate).await;
                if interruption == CrashAndListed {
                    h.remote("a").expire_cursors();
                }
                h.crash_engine().await;
                if interruption == CrashAndExpired {
                    h.remote("a").expire_uploads();
                }
                gate.release();
            }
            h.converge("a").await;
            assert_eq!(
                h.remote("a").read(&h.remote_id("a", "d/doc.txt")),
                content,
                "{size} {interruption:?}"
            );
            assert_eq!(h.local("a").read("d/doc.txt"), content);
            h.finish().await;
        }
    }
}

/// The name that the upload took stays behind when the file moves before the upload ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_new_file_moved_while_it_is_sent_arrives_at_its_new_place_suite_regular() {
    for service in CLOUDS {
        for (endpoint, size) in [
            (Endpoint::UploadStart, LARGE),
            (Endpoint::UploadChunk, LARGE),
            (Endpoint::UploadChunk, 101),
        ] {
            for (applied, lost) in [(false, false), (true, false), (false, true), (true, true)] {
                if endpoint == Endpoint::UploadStart && applied && lost {
                    // Nothing tells the empty file it leaves from one that a person created.
                    continue;
                }
                let case = format!("{service:?} {endpoint:?} {size} applied={applied} lost={lost}");
                let content = bytes(41, size);
                let h = Scenario::new("new-file-moved")
                    .service(service)
                    .account("a", Seed::new().local_dir("d").local_dir("t"))
                    .launch(Mode::Plain)
                    .await;
                h.converge("a").await;
                let gate = Gate::new();
                let fault = match (applied, lost) {
                    (false, false) => Fault::Hold(gate.clone()),
                    (true, false) => Fault::HoldAfterApply(gate.clone()),
                    (false, true) => Fault::Drop,
                    (true, true) => Fault::DropAfterApply,
                };
                h.inject("a", endpoint, fault, Some(1));
                h.local("a").write_atomic("d/doc.bin", &content);
                if lost {
                    h.wait_until("the lost request", |h| h.faults_hit("a") == 1)
                        .await;
                } else {
                    h.wait_gate(&gate).await;
                }
                h.local("a").rename("d/doc.bin", "t/doc.bin");
                gate.release();
                let done = tokio::time::timeout(Duration::from_secs(30), h.converge("a")).await;
                assert!(done.is_ok(), "{case}: {}", h.dump());
                let id = h.remote_id("a", "t/doc.bin");
                assert_eq!(h.remote("a").read(&id), content, "{case}");
                assert!(!h.remote_has("a", "d/doc.bin"), "{case}");
                h.finish().await;
            }
        }
    }
}

/// Someone creates a file with the same name while an upload is interrupted. The local item is
/// already registered without a remote one, and the conflict must still reach the person.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_name_taken_during_an_interrupted_upload_is_a_conflict_to_answer_suite_regular() {
    use crate::conflicts::{ConflictChoice, ResolveConflictRequest};
    for service in CLOUDS {
        for choice in [ConflictChoice::KeepLocal, ConflictChoice::KeepRemote] {
            for other in [&b"another"[..], b""] {
                let mut h = Scenario::new("taken-name")
                    .service(service)
                    .account("a", Seed::new().local_file("doc.txt", b"content"))
                    .prepare()
                    .await;
                let gate = Gate::new();
                let held = Fault::Hold(gate.clone());
                h.inject("a", Endpoint::UploadChunk, held, Some(1));
                h.start("a", Mode::Plain).await;
                h.wait_gate(&gate).await;
                let root = h.remote_root("a");
                let id = h.remote("a").create_file(&root, "doc.txt", other);
                gate.release();
                let account = h.acct("a").account.id.clone();
                let start = std::time::Instant::now();
                let conflict = loop {
                    let conflicts = h.engine.list_conflicts(account.clone()).await.unwrap();
                    if let Some(conflict) = conflicts.into_iter().next() {
                        break conflict;
                    }
                    let case = (service, choice, other.len());
                    assert!(start.elapsed().as_secs() < 20, "{case:?}: {}", h.dump());
                    tokio::time::sleep(Duration::from_millis(25)).await;
                };
                h.engine
                    .resolve_conflict(ResolveConflictRequest {
                        account_id: account,
                        conflict_id: conflict.id,
                        choice,
                        expected_revision: conflict.revision,
                    })
                    .await
                    .unwrap();
                h.converge("a").await;
                let kept = match choice {
                    ConflictChoice::KeepLocal => b"content",
                    ConflictChoice::KeepRemote => other,
                };
                assert_eq!(h.local("a").read("doc.txt"), kept);
                assert_eq!(h.remote("a").read(&id), kept);
                h.finish().await;
            }
        }
    }
}

/// Graph refuses an empty body sent without its length.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn empty_files_reach_the_cloud_suite_regular() {
    for service in CLOUDS {
        let h = Scenario::new("cloud-empty")
            .service(service)
            .account(
                "a",
                Seed::new()
                    .local_file("new.txt", b"")
                    .remote_file("emptied.txt", b"content"),
            )
            .launch(Mode::Plain)
            .await;
        h.converge("a").await;
        assert!(h.remote_has("a", "new.txt"));
        let id = h.remote_id("a", "emptied.txt");
        h.local("a").write("emptied.txt", b"");
        h.converge("a").await;
        assert_eq!(h.remote("a").read(&id), b"");
        h.finish().await;
    }
}

/// The upload was committed, its answer was lost and the file left before the Engine came
/// back. Its session no longer takes parts, and the local file is still to be sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_committed_cloud_upload_deleted_before_recovery_is_sent_again_suite_extended() {
    for service in CLOUDS {
        let mut h = Scenario::new("cloud-upload-committed")
            .service(service)
            .account("a", Seed::new().local_file("small.txt", b"small"))
            .prepare()
            .await;
        let gate = Gate::new();
        h.inject(
            "a",
            Endpoint::UploadChunk,
            Fault::HoldAfterApply(gate.clone()),
            Some(1),
        );
        h.start("a", Mode::Plain).await;
        h.wait_gate(&gate).await;
        // It leaves before the restart, which could otherwise confirm the upload first.
        let lost = h.remote_id("a", "small.txt");
        h.remote("a").trash(&lost);
        h.crash_engine().await;
        gate.release();
        h.converge("a").await;
        let sent = h.remote_id("a", "small.txt");
        assert_ne!(sent, lost);
        assert_eq!(h.remote("a").read(&sent), b"small");
        assert_eq!(creates(&h), 2);
        h.finish().await;
    }
}

/// OneDrive forgets the session of a file that changed meanwhile, and Dropbox refuses to end it.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_file_edited_in_the_cloud_during_its_upload_is_not_replaced_suite_regular() {
    for service in CLOUDS {
        let content = bytes(33, LARGE);
        let h = Scenario::new("cloud-upload-overtaken")
            .service(service)
            .account("a", Seed::new().remote_file("file.bin", b"first"))
            .launch(Mode::Plain)
            .await;
        h.converge("a").await;
        let id = h.remote_id("a", "file.bin");
        let gate = Gate::new();
        h.inject(
            "a",
            Endpoint::UploadChunk,
            Fault::Hold(gate.clone()),
            Some(1),
        );
        h.local("a").write("file.bin", &content);
        h.refresh("a").await;
        h.wait_gate(&gate).await;
        h.remote("a").modify(&id, b"edited in the cloud");
        gate.release();
        h.wait_until("the conflict", |h| {
            h.blocker("a") == Some(crate::SynchronizationIssueKind::Conflict)
        })
        .await;
        assert_eq!(h.remote("a").read(&id), b"edited in the cloud");
        assert_eq!(h.local("a").read("file.bin"), content);
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_folder_renamed_during_a_cloud_upload_is_not_created_again_suite_extended() {
    for service in CLOUDS {
        let content = bytes(32, LARGE);
        let h = Scenario::new("cloud-upload-moved")
            .service(service)
            .account("a", Seed::new().remote_file("folder/small.txt", b"small"))
            .launch(Mode::Plain)
            .await;
        h.converge("a").await;
        let folder = h.remote_id("a", "folder");
        let gate = Gate::new();
        h.inject(
            "a",
            Endpoint::UploadChunk,
            Fault::Hold(gate.clone()),
            Some(1),
        );
        h.local("a").write("folder/large.bin", &content);
        h.refresh("a").await;
        h.wait_gate(&gate).await;
        h.remote("a").rename(&folder, "renamed");
        gate.release();
        h.converge("a").await;
        assert_eq!(h.remote("a").children(&h.remote_root("a")).len(), 1);
        assert_eq!(h.remote_id("a", "renamed"), folder);
        assert_eq!(
            h.remote("a").read(&h.remote_id("a", "renamed/large.bin")),
            content
        );
        assert_eq!(creates(&h), 1);
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn local_names_differing_only_in_case_are_reported_and_kept_suite_regular() {
    for service in CLOUDS {
        let h = Scenario::new("cloud-letter-case")
            .service(service)
            .account(
                "a",
                Seed::new()
                    .remote_file("Report.txt", b"remote")
                    .local_file("other.txt", b"independent"),
            )
            .launch(Mode::Plain)
            .await;
        h.converge("a").await;
        h.local("a").write("report.txt", b"second");
        h.settle("a").await;
        assert!(!h.converged("a"));
        // A new analysis of the file hides its problem for an instant.
        h.wait_until("the name to be reported", |h| h.blocker("a").is_some())
            .await;
        // Neither file is renamed, merged or removed, here or in the service.
        assert_eq!(h.local("a").read("Report.txt"), b"remote");
        assert_eq!(h.local("a").read("report.txt"), b"second");
        assert_eq!(
            h.remote("a").read(&h.remote_id("a", "Report.txt")),
            b"remote"
        );
        assert_eq!(h.remote("a").children(&h.remote_root("a")).len(), 2);
        // The person settles it by choosing another name.
        h.local("a").rename("report.txt", "report 2.txt");
        h.converge("a").await;
        assert_eq!(
            h.remote("a").read(&h.remote_id("a", "report 2.txt")),
            b"second"
        );
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_name_only_the_service_takes_as_equal_is_refused_without_insisting_suite_regular() {
    for service in CLOUDS {
        let h = Scenario::new("cloud-accents")
            .service(service)
            .account("a", Seed::new().remote_file("caf\u{e9}.txt", b"remote"))
            .launch(Mode::Plain)
            .await;
        h.converge("a").await;
        h.local("a").write("cafe\u{301}.txt", b"local");
        h.settle("a").await;
        assert!(!h.converged("a"));
        // A new analysis of the file hides its problem for an instant.
        h.wait_until("the name to be reported", |h| h.blocker("a").is_some())
            .await;
        let requests = h.requests("a", Endpoint::Metadata);
        h.observe_cycles("a", 3).await;
        // A requested check asks for the name again at most once.
        assert!(h.requests("a", Endpoint::Metadata) <= requests + 3);
        assert!(h.api_mutations("a").is_empty());
        assert_eq!(h.local("a").read("cafe\u{301}.txt"), b"local");
        assert_eq!(h.local("a").read("caf\u{e9}.txt"), b"remote");
        h.finish().await;
    }
}

/// Type the Engine gives to Dropbox documents that cannot be downloaded, such as Paper.
const DOCUMENT: &str = "application/vnd.drivesync.document";

/// Work accounts of OneDrive write properties in Office files as soon as they arrive.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_file_altered_by_onedrive_as_it_arrives_reaches_the_computer_suite_regular() {
    let h = Scenario::new("onedrive-altered-upload")
        .service(Service::OneDrive)
        .account("a", Seed::new().remote_file("old.docx", b"old"))
        .launch(Mode::Plain)
        .await;
    h.converge("a").await;
    h.remote("a").alter_received_documents();
    h.local("a").write("new.docx", b"new");
    h.converge("a").await;
    assert_eq!(h.local("a").read("new.docx"), b"new with properties");
    h.local("a").write("old.docx", b"edited");
    h.converge("a").await;
    assert_eq!(h.local("a").read("old.docx"), b"edited with properties");
    assert_eq!(h.blocker("a"), None);
    h.finish().await;
}

/// Type the Engine gives to OneNote notebooks.
const NOTEBOOK: &str = "application/vnd.drivesync.notebook";

/// The files of a notebook have no hash and are not synchronized. The notebook behaves as any
/// other native document, and its contents change without another transfer.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn onenote_notebooks_are_references_that_open_in_the_browser_suite_regular() {
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::onenote_notebooks_are_references_that_open_in_the_browser_suite_regular"
        ),
        notebooks(),
    )
    .await;
}

async fn notebooks() {
    for mode in [Mode::TrashPropagation, Mode::OnDemandTrash] {
        let mut h = Scenario::new("onedrive-notebook")
            .service(Service::OneDrive)
            .account(
                "a",
                Seed::new()
                    .remote_dir("Aulas")
                    .native_file("Bloco", NOTEBOOK)
                    .remote_file("beside.txt", b"content"),
            )
            .launch(mode)
            .await;
        h.converge("a").await;
        assert_eq!(h.blocker("a"), None);
        let id = h.remote_id("a", "Bloco");
        let open = |h: &Harness, path: &str| {
            let path = h.local("a").path(path);
            let engine = h.engine.clone();
            async move { engine.native_reference_url(path).await }
        };
        assert_eq!(
            open(&h, "Bloco.dsone").await.unwrap(),
            format!("https://onedrive.live.com/doc.aspx?resid={id}")
        );
        h.local("a").rename("Bloco.dsone", "Aulas/Caderno.dsone");
        h.converge("a").await;
        assert_eq!(h.remote_id("a", "Aulas/Caderno"), id);
        h.remote("a").rename(&id, "Atas");
        h.converge("a").await;
        assert!(open(&h, "Aulas/Atas.dsone").await.is_ok());
        h.restart_engine().await;
        h.converge("a").await;
        if mode == Mode::TrashPropagation {
            h.remote("a").trash(&id);
        } else {
            h.local("a").trash("Aulas/Atas.dsone");
        }
        h.converge("a").await;
        assert!(!h.local("a").exists("Aulas/Atas.dsone"));
        assert_eq!(h.remote("a").trashed().len(), 1);
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn dropbox_documents_are_references_that_open_in_the_browser_suite_regular() {
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::dropbox_documents_are_references_that_open_in_the_browser_suite_regular"
        ),
        documents(),
    )
    .await;
}

async fn documents() {
    for mode in [Mode::TrashPropagation, Mode::OnDemandTrash] {
        let mut h = Scenario::new("dropbox-document")
            .service(Service::Dropbox)
            .account(
                "a",
                Seed::new()
                    .remote_dir("Fotos")
                    .native_file("Notas & ideias.paper", DOCUMENT)
                    .remote_file("beside.txt", b"content"),
            )
            .launch(mode)
            .await;
        h.converge("a").await;
        let id = h.remote_id("a", "Notas & ideias.paper");
        let key = id.trim_start_matches("id:").to_owned();
        let open = |h: &Harness, path: &str| {
            let path = h.local("a").path(path);
            let engine = h.engine.clone();
            async move { engine.native_reference_url(path).await }
        };
        assert_eq!(
            open(&h, "Notas & ideias.dspaper").await.unwrap(),
            format!("https://www.dropbox.com/scl/fi/{key}/Notas%20&%20ideias.paper?dl=0")
        );

        // The address follows the document, wherever it was moved from.
        h.local("a")
            .rename("Notas & ideias.dspaper", "Fotos/Notas.dspaper");
        h.converge("a").await;
        assert_eq!(h.remote_id("a", "Fotos/Notas.paper"), id);
        assert_eq!(
            open(&h, "Fotos/Notas.dspaper").await.unwrap(),
            format!("https://www.dropbox.com/scl/fi/{key}/Notas.paper?dl=0")
        );
        h.remote("a").rename(&id, "Atas.paper");
        h.converge("a").await;
        assert!(h.local("a").exists("Fotos/Atas.dspaper"));

        // The address needs the service.
        h.set_unavailable("a", true);
        assert!(open(&h, "Fotos/Atas.dspaper").await.is_err());
        h.set_unavailable("a", false);
        h.restart_engine().await;
        h.converge("a").await;
        assert!(open(&h, "Fotos/Atas.dspaper").await.is_ok());

        if mode == Mode::TrashPropagation {
            h.remote("a").trash(&id);
        } else {
            h.local("a").trash("Fotos/Atas.dspaper");
        }
        h.converge("a").await;
        assert!(!h.local("a").exists("Fotos/Atas.dspaper"));
        assert_eq!(h.remote("a").trashed().len(), 1);
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn dropbox_paper_reported_as_downloadable_is_still_a_reference_suite_regular() {
    if only_for_a_single_folder() {
        return;
    }
    for mode in [Mode::Plain, Mode::OnDemand] {
        let h = Scenario::new("dropbox-downloadable-paper")
            .service(Service::Dropbox)
            .account("a", Seed::new().native_file("Modelo.papert", DOCUMENT))
            .launch(mode)
            .await;
        h.converge("a").await;
        assert_eq!(h.requests("a", Endpoint::Download), 0);
        // The service gave no address for this one, so its folder is shown.
        assert_eq!(
            h.engine
                .native_reference_url(h.local("a").path("Modelo.dspapert"))
                .await
                .unwrap(),
            "https://www.dropbox.com/home?preview=Modelo.papert"
        );
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_sent_document_is_replaced_by_its_reference_suite_regular() {
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::a_sent_document_is_replaced_by_its_reference_suite_regular"
        ),
        sent_document(),
    )
    .await;
}

/// The service turns a sent file into a document. Once it confirms the same content, the file
/// goes to the trash and the reference takes its place.
async fn sent_document() {
    for (mode, name, reference) in [
        (Mode::Plain, "local.web", "local.dsweb"),
        (Mode::TrashPropagation, "local.paper", "local.dspaper"),
        (Mode::OnDemandTrash, "local.gsheet", "local.dsgsheet"),
    ] {
        let mut h = Scenario::new("dropbox-sent-document")
            .service(Service::Dropbox)
            .account("a", Seed::new().remote_file("beside.txt", b"content"))
            .launch(mode)
            .await;
        h.converge("a").await;
        h.local("a").write(name, name.as_bytes());
        h.wait_until("the reference takes the place of the file", |h| {
            h.local("a").exists(reference)
        })
        .await;
        h.converge("a").await;
        assert!(!h.local("a").exists(name));
        let id = h.remote_id("a", name);
        assert_eq!(h.remote("a").read(&id), name.as_bytes());
        assert!(!h.remote("a").is_trashed(&id));
        assert_eq!(creates(&h), 1);
        let retained: Vec<_> = std::fs::read_dir(super::super::trash_files())
            .unwrap()
            .map(|entry| std::fs::read(entry.unwrap().path()).unwrap())
            .collect();
        assert!(retained.contains(&name.as_bytes().to_vec()));

        // The file that left is not taken for a deletion by the user.
        h.restart_engine().await;
        h.converge("a").await;
        assert_eq!(h.remote_id("a", name), id);
        assert!(h.local("a").exists(reference));
        assert_eq!(creates(&h), 1);
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_sent_document_stays_when_references_cannot_replace_it_suite_regular() {
    let h = Scenario::new("dropbox-sent-document-upload-only")
        .service(Service::Dropbox)
        .account("a", Seed::new())
        .launch(Mode::Policy(crate::SynchronizationPreferences {
            direction: crate::SynchronizationDirection::UploadOnly,
            ..Default::default()
        }))
        .await;
    h.converge("a").await;
    h.local("a").write("local.web", b"local content");
    h.wait_until("the document arrived", |h| h.remote_has("a", "local.web"))
        .await;
    h.observe_cycles("a", 2).await;
    assert_eq!(h.local("a").read("local.web"), b"local content");
    assert_eq!(creates(&h), 1);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_sent_document_whose_answer_was_lost_keeps_both_sides_suite_extended() {
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::a_sent_document_whose_answer_was_lost_keeps_both_sides_suite_extended"
        ),
        lost_document_answer(),
    )
    .await;
}

/// Without the answer nothing tells which content arrived, so the file stays and is reported.
async fn lost_document_answer() {
    let mut h = Scenario::new("dropbox-sent-document-crash")
        .service(Service::Dropbox)
        .account("a", Seed::new().local_file("local.web", b"local content"))
        .prepare()
        .await;
    let gate = Gate::new();
    h.inject(
        "a",
        Endpoint::UploadChunk,
        Fault::HoldAfterApply(gate.clone()),
        Some(1),
    );
    h.start("a", Mode::Plain).await;
    h.wait_gate(&gate).await;
    h.crash_engine().await;
    gate.release();
    h.wait_until("the local file is reported", |h| {
        matches!(
            h.blocker("a"),
            Some(crate::SynchronizationIssueKind::Unsupported(_))
        )
    })
    .await;
    assert_eq!(h.local("a").read("local.web"), b"local content");
    assert_eq!(
        h.remote("a").read(&h.remote_id("a", "local.web")),
        b"local content"
    );
    h.local("a").trash("local.web");
    h.converge("a").await;
    assert!(h.local("a").exists("local.dsweb"));
    assert_eq!(creates(&h), 1);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_reported_local_document_gives_way_to_its_reference_once_deleted_suite_regular() {
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::a_reported_local_document_gives_way_to_its_reference_once_deleted_suite_regular"
        ),
        reported_document_deleted(),
    )
    .await;
}

/// The service turned a sent file into a document without confirming its content, so both
/// sides kept what they had. Deleting the local file settles it: the document stays and its
/// reference appears.
async fn reported_document_deleted() {
    for mode in [Mode::Plain, Mode::TrashPropagation, Mode::OnDemandTrash] {
        let h = Scenario::new("dropbox-local-document-deleted")
            .service(Service::Dropbox)
            .account("a", Seed::new().remote_file("beside.txt", b"content"))
            .launch(mode)
            .await;
        h.converge("a").await;
        h.remote("a").alter_received_documents();
        h.local("a").write("local.web", b"local content");
        h.wait_until("the local file is reported", |h| {
            matches!(
                h.blocker("a"),
                Some(crate::SynchronizationIssueKind::Unsupported(_))
            )
        })
        .await;
        assert_eq!(h.local("a").read("local.web"), b"local content");
        let id = h.remote_id("a", "local.web");
        h.local("a").trash("local.web");
        h.converge("a").await;
        assert_eq!(h.remote_id("a", "local.web"), id);
        assert_eq!(h.remote("a").read(&id), b"local content");
        assert!(h.local("a").exists("local.dsweb"));

        // From here on it is an ordinary reference.
        if mode != Mode::Plain {
            h.local("a").trash("local.dsweb");
            h.converge("a").await;
            assert!(h.remote("a").trashed().iter().any(|entry| entry.0 == id));
        }
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_file_that_becomes_a_document_is_replaced_by_its_reference_suite_regular() {
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::a_file_that_becomes_a_document_is_replaced_by_its_reference_suite_regular"
        ),
        converted_file(),
    )
    .await;
}

/// The service describes as a document an item that was synchronized as an ordinary file.
async fn converted_file() {
    for (mode, running) in [
        (Mode::Plain, true),
        (Mode::Plain, false),
        (Mode::TrashPropagation, true),
        (Mode::OnDemandTrash, true),
        (Mode::OnDemandTrash, false),
    ] {
        let mut h = Scenario::new("dropbox-converted-file")
            .service(Service::Dropbox)
            .account(
                "a",
                Seed::new()
                    .remote_file("site.web", b"content")
                    .remote_file("folder/notes.web", b"notes"),
            )
            .launch(mode)
            .await;
        h.converge("a").await;
        let names = ["site.web", "folder/notes.web"];
        let ids = names.map(|name| h.remote_id("a", name));
        if !running {
            h.stop("a").await;
        }
        for id in &ids {
            h.remote("a").become_document(id);
        }
        if running {
            h.refresh("a").await;
        } else {
            h.start("a", mode).await;
        }
        for round in 0..2 {
            h.converge("a").await;
            for (name, reference) in [
                ("site.web", "site.dsweb"),
                ("folder/notes.web", "folder/notes.dsweb"),
            ] {
                assert!(
                    h.local("a").exists(reference),
                    "{mode:?} {round} {reference}"
                );
                assert!(!h.local("a").exists(name));
                assert!(!h.local("a").exists(&format!("{name}.dsync")));
            }
            assert_eq!(names.map(|name| h.remote_id("a", name)), ids);
            assert!(ids.iter().all(|id| !h.remote("a").is_trashed(id)));
            h.restart_engine().await;
        }
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn an_edited_file_that_becomes_a_document_waits_for_the_user_suite_regular() {
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::an_edited_file_that_becomes_a_document_waits_for_the_user_suite_regular"
        ),
        converted_and_edited(),
    )
    .await;
}

/// The edit cannot be sent to a document, so it stays and is reported. Once the user moves or
/// deletes it, the reference appears, also when the item had a conflict from before.
async fn converted_and_edited() {
    for conflicted in [false, true] {
        let mut h = Scenario::new("dropbox-converted-edited-file")
            .service(Service::Dropbox)
            .account("a", Seed::new().remote_file("site.web", b"content"))
            .launch(Mode::TrashPropagation)
            .await;
        h.converge("a").await;
        let id = h.remote_id("a", "site.web");
        h.stop("a").await;
        h.local("a").write("site.web", b"edited here");
        if conflicted {
            h.remote("a").modify(&id, b"edited there");
            h.start("a", Mode::TrashPropagation).await;
            h.wait_until("the conflict", |h| {
                h.inventory("a")
                    .iter()
                    .any(|item| item.prior_conflict.is_some())
            })
            .await;
            h.stop("a").await;
        }
        h.remote("a").become_document(&id);
        h.start("a", Mode::TrashPropagation).await;
        h.wait_until("the local file is reported", |h| {
            matches!(
                h.blocker("a"),
                Some(crate::SynchronizationIssueKind::Unsupported(_))
            )
        })
        .await;
        assert_eq!(h.local("a").read("site.web"), b"edited here");
        h.local("a").trash("site.web");
        h.converge("a").await;
        assert!(h.local("a").exists("site.dsweb"));
        assert_eq!(h.remote_id("a", "site.web"), id);
        assert!(!h.remote("a").is_trashed(&id));
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn dropbox_references_carry_one_extension_and_keep_the_document_type_suite_regular() {
    let h = Scenario::new("dropbox-reference-names")
        .service(Service::Dropbox)
        .account(
            "a",
            Seed::new()
                .native_file("site.web", DOCUMENT)
                .native_file("texto.gdoc", DOCUMENT)
                .native_file("planilha.gsheet", DOCUMENT)
                .native_file("slides.gslides", DOCUMENT)
                .native_file("OUTRO.PAPER", DOCUMENT)
                .native_file("desconhecido", DOCUMENT),
        )
        .launch(Mode::Plain)
        .await;
    h.converge("a").await;
    for name in [
        "site.dsweb",
        "texto.dsgdoc",
        "planilha.dsgsheet",
        "slides.dsgslides",
        "OUTRO.PAPER.dsdbxdoc",
        "desconhecido.dsdbxdoc",
    ] {
        assert!(h.local("a").exists(name), "{name}");
    }
    let id = h.remote_id("a", "planilha.gsheet");
    h.local("a").rename("planilha.dsgsheet", "contas.dsgsheet");
    h.converge("a").await;
    assert_eq!(h.remote_id("a", "contas.gsheet"), id);

    // Another type is not a new name: nothing is sent and the problem is reported.
    let mutations = h.api_mutations("a").len();
    h.local("a").rename("texto.dsgdoc", "texto.dsgsheet");
    h.wait_until("the changed type is reported", |h| h.blocker("a").is_some())
        .await;
    assert_eq!(h.api_mutations("a").len(), mutations);
    h.local("a").rename("texto.dsgsheet", "texto.dsgdoc");
    h.converge("a").await;
    h.finish().await;
}

/// Puts back a file that the simulated user moved to the desktop trash.
fn put_back(h: &Harness, name: &str) {
    h.note("local: restore the file from the desktop trash");
    let trashed = std::fs::read_dir(super::super::trash_files())
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| entry.file_name().to_string_lossy().starts_with(name))
        .unwrap();
    std::fs::rename(trashed.path(), h.local("a").path(name)).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn deletions_recorded_before_the_observations_were_lost_still_count_suite_regular() {
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::deletions_recorded_before_the_observations_were_lost_still_count_suite_regular"
        ),
        async {
            for service in CLOUDS {
                let mut h = Scenario::new("cloud-forgotten-deletions")
                    .service(service)
                    .account(
                        "a",
                        Seed::new()
                            .remote_file("back.txt", b"content")
                            .remote_file("gone.txt", b"gone"),
                    )
                    .launch(Mode::TrashPropagation)
                    .await;
                h.converge("a").await;
                let (back, gone) = (h.remote_id("a", "back.txt"), h.remote_id("a", "gone.txt"));
                h.remote("a").trash(&gone);
                h.local("a").trash("back.txt");
                h.converge("a").await;
                assert!(!h.local("a").exists("gone.txt"));
                assert!(h.remote("a").is_trashed(&back));
                h.stop("a").await;
                forget_observations(&h);
                put_back(&h, "back.txt");
                h.start("a", Mode::TrashPropagation).await;
                h.converge("a").await;
                assert_eq!(h.local("a").read("back.txt"), b"content");
                assert_eq!(h.remote_id("a", "back.txt"), back);
                assert!(!h.remote("a").is_trashed(&back));
                assert!(h.remote("a").is_trashed(&gone));
                assert!(!h.local("a").exists("gone.txt"));
                h.finish().await;
            }
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn references_restored_after_their_deletion_return_to_the_provider_suite_regular() {
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::references_restored_after_their_deletion_return_to_the_provider_suite_regular"
        ),
        async {
            for (service, mime, name, reference) in [
                (Service::Dropbox, DOCUMENT, "N.paper", "N.dspaper"),
                (Service::OneDrive, NOTEBOOK, "N", "N.dsone"),
                (
                    Service::Google,
                    "application/vnd.google-apps.spreadsheet",
                    "N",
                    "N.dsgsheet",
                ),
            ] {
                let h = Scenario::new("restored-reference")
                    .service(service)
                    .account("a", Seed::new().native_file(name, mime))
                    .launch(Mode::TrashPropagation)
                    .await;
                h.converge("a").await;
                let id = h.remote_id("a", name);
                let before = h.local("a").read(reference);
                h.local("a").trash(reference);
                h.converge("a").await;
                assert!(h.remote("a").is_trashed(&id));
                put_back(&h, reference);
                h.converge("a").await;
                assert_eq!(h.local("a").read(reference), before);
                assert_eq!(h.remote_id("a", name), id);
                assert!(!h.remote("a").is_trashed(&id));
                h.finish().await;
            }
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_conflict_recorded_meanwhile_does_not_hold_back_a_restored_file_suite_regular() {
    // With selected folders, what comes back changed is a new item: see `selected_moves`.
    if only_for_a_single_folder() {
        return;
    }
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::a_conflict_recorded_meanwhile_does_not_hold_back_a_restored_file_suite_regular"
        ),
        async {
            for service in [Service::Google, Service::Dropbox, Service::OneDrive] {
                let h = Scenario::new("restored-conflict")
                    .service(service)
                    .account("a", Seed::new().remote_file("back.txt", b"content"))
                    .launch(Mode::TrashPropagation)
                    .await;
                h.converge("a").await;
                let id = h.remote_id("a", "back.txt");
                let path = h.local("a").path("back.txt");
                let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
                h.local("a").trash("back.txt");
                h.converge("a").await;

                // Changed content is a conflict; the content that was deleted is not.
                put_back(&h, "back.txt");
                std::fs::write(&path, b"changed").unwrap();
                h.wait_until("the changed file is in conflict", |h| {
                    h.blocker("a") == Some(crate::SynchronizationIssueKind::Conflict)
                })
                .await;
                assert!(h.remote("a").is_trashed(&id));
                std::fs::write(&path, b"content").unwrap();
                std::fs::File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(modified)
                    .unwrap();
                h.converge("a").await;
                assert_eq!(h.remote_id("a", "back.txt"), id);
                assert!(!h.remote("a").is_trashed(&id));
                h.finish().await;
            }
        },
    )
    .await;
}

/// Dropbox refuses a write while another one holds the account. Nothing was applied, so it is
/// sent again and never treated as a lost answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_busy_cloud_is_asked_again_without_a_recovery_suite_regular() {
    for service in CLOUDS {
        for refusals in [3, 9] {
            let h = Scenario::new("cloud-busy")
                .service(service)
                .concurrency(4)
                .account("a", Seed::new().local_file("doc.txt", b"doc"))
                .launch(Mode::Plain)
                .await;
            h.converge("a").await;
            for endpoint in [Endpoint::Create, Endpoint::UploadChunk, Endpoint::Update] {
                h.inject("a", endpoint, Fault::Status(429), Some(refusals));
            }
            let mut views = h
                .engine
                .subscribe_account_synchronization_view(&h.acct("a").account.id)
                .unwrap();
            let recovered = tokio::spawn(async move {
                while let Some(view) = views.changed().await {
                    let mut pending = view.root.iter().flat_map(|root| &root.pending);
                    if pending
                        .any(|p| p.issue.kind == crate::SynchronizationIssueKind::RecoveryRequired)
                    {
                        return;
                    }
                }
            });
            for folder in 0..4 {
                h.local("a")
                    .write(&format!("new/{folder}/file.txt"), b"content");
            }
            h.local("a").rename("doc.txt", "named.txt");
            h.converge("a").await;
            assert!(!recovered.is_finished(), "{service:?} {refusals}");
            recovered.abort();
            h.finish().await;
        }
    }
}
