//! One account disconnected and connected again over the folder it already synchronized.
use super::super::*;
use crate::placeholder::Placeholder;
use std::{collections::BTreeMap, os::unix::fs::MetadataExt};

const DOCUMENT: &str = "application/vnd.google-apps.document";

fn scenario(name: &'static str) -> Scenario {
    Scenario::new(name).account(
        "a",
        Seed::new()
            .local_file("own.txt", b"conventional content")
            .remote_file("docs/deep/report.pdf", b"remote content")
            .remote_file("top.bin", b"another remote file")
            .native_file("docs/notes", DOCUMENT),
    )
}

/// Inode and bytes of every regular file, so a rewrite with equal bytes is noticed too.
fn files(local: &Local) -> BTreeMap<String, (u64, Vec<u8>)> {
    local
        .tree()
        .into_iter()
        .filter_map(|entry| {
            let path = local.path(&entry.path);
            let metadata = std::fs::metadata(&path).unwrap();
            metadata
                .is_file()
                .then(|| (entry.path, (metadata.ino(), std::fs::read(path).unwrap())))
        })
        .collect()
}

/// Proofs that the application keeps about folders that were disconnected.
fn released(h: &Harness) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(&h.engine.inner.synchronization_directory)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("released-"))
        .map(|entry| entry.path())
        .collect()
}

/// Removes the proof that an earlier connection used this folder; the current scope's stays.
fn forget_former_connections(h: &Harness, label: &str) {
    let mut request = h.acct(label).request();
    request.account_id = h.acct(label).connection();
    let current = synchronization::root_id(&request).0;
    for entry in std::fs::read_dir(h.local(label).path(".drivesync")).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name().to_string_lossy() != format!("root-{current}.json") {
            std::fs::remove_file(entry.path()).unwrap();
        }
    }
    for proof in released(h) {
        std::fs::remove_file(proof).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_reconnected_account_adopts_its_former_references_untouched_suite_regular() {
    let mut h = scenario("reconnect-adoption").launch(Mode::OnDemand).await;
    h.converge("a").await;
    let before = files(&h.local("a"));
    assert_eq!(before.len(), 4, "{:?}", before.keys());
    h.reconnect("a").await;
    assert!(
        !h.local("a").exists(".drivesync"),
        "disconnecting leaves nothing of its own in the folder"
    );
    let mutations = h.api_mutations("a").len();
    h.start("a", Mode::OnDemand).await;
    h.converge("a").await;
    assert_eq!(files(&h.local("a")), before, "no local file was rewritten");
    assert_eq!(h.api_mutations("a").len(), mutations);
    assert_eq!(h.requests("a", Endpoint::Download), 0);
    let account = h.acct("a").account.id.clone();
    for path in [
        "docs/deep/report.pdf.dsync",
        "top.bin.dsync",
        "docs/notes.dsgdoc",
    ] {
        let descriptor = Placeholder::decode(&h.local("a").read(path)).unwrap();
        assert_ne!(descriptor.identity().account_id, account);
        assert!(
            h.inventory("a").iter().any(|item| {
                item.identity.item_id.as_ref() == Some(&descriptor.identity().item_id)
                    && item.identity.remote_id.as_ref() == Some(&descriptor.identity().remote_id)
            }),
            "{path} keeps the item it names"
        );
    }

    // The confirmed Inventory vouches for adopted references from here on.
    forget_former_connections(&h, "a");
    h.restart_engine().await;
    h.converge("a").await;
    assert_eq!(files(&h.local("a")), before);
    assert!(h
        .engine
        .native_reference_url(h.local("a").path("docs/notes.dsgdoc"))
        .await
        .is_ok());
    let top = h.remote_id("a", "top.bin");
    std::fs::rename(
        h.local("a").path("top.bin.dsync"),
        h.local("a").path("renamed.bin.dsync"),
    )
    .unwrap();
    h.converge("a").await;
    assert_eq!(h.remote_id("a", "renamed.bin"), top);
    let report = Placeholder::decode(&h.local("a").read("docs/deep/report.pdf.dsync")).unwrap();
    let target = tokio::time::timeout(
        h.remaining(),
        h.engine
            .materialize(account, report.identity().item_id.clone()),
    )
    .await
    .unwrap_or_else(|_| h.fail("the adopted placeholder was not materialized"))
    .unwrap();
    assert_eq!(target, h.local("a").path("docs/deep/report.pdf"));
    h.converge("a").await;
    assert_eq!(h.local("a").read("docs/deep/report.pdf"), b"remote content");
    assert!(!h.local("a").exists("docs/deep/report.pdf.dsync"));
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn references_without_a_proven_former_connection_stay_unassociated_suite_regular() {
    if only_for_a_single_folder() {
        return;
    }
    let mut h = scenario("reconnect-unproven").launch(Mode::OnDemand).await;
    h.converge("a").await;
    let before = files(&h.local("a"));
    h.reconnect("a").await;
    let mutations = h.api_mutations("a").len();
    for proof in released(&h) {
        std::fs::remove_file(proof).unwrap();
    }
    h.start("a", Mode::OnDemand).await;
    h.observe_cycles("a", 3).await;
    assert_eq!(files(&h.local("a")), before);
    assert_eq!(h.api_mutations("a").len(), mutations);
    assert!(
        h.inventory("a").is_empty(),
        "nothing pairs without the binding"
    );
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_former_reference_that_no_longer_matches_its_item_is_preserved_suite_regular() {
    let mut h = scenario("reconnect-mismatch").launch(Mode::OnDemand).await;
    h.converge("a").await;
    h.reconnect("a").await;
    let local = h.local("a");
    // A copy, and a descriptor moved onto the name of another item.
    let top = local.read("top.bin.dsync");
    let report = local.read("docs/deep/report.pdf.dsync");
    local.write("copy.bin.dsync", &top);
    local.write("top.bin.dsync", &report);
    let before = files(&local);
    let mutations = h.api_mutations("a").len();
    let (top, report) = (
        h.remote_id("a", "top.bin"),
        h.remote_id("a", "docs/deep/report.pdf"),
    );
    h.start("a", Mode::OnDemand).await;
    h.wait_until("the intact reference to be adopted", |h| {
        h.observe_inventory("a").is_ok_and(|items| {
            items.iter().any(|item| {
                item.baseline.state == crate::inventory::models::BaselineState::Synced
                    && item
                        .identity
                        .remote_id
                        .as_ref()
                        .is_some_and(|id| id.0 == report)
            })
        })
    })
    .await;
    h.observe_cycles("a", 3).await;
    assert_eq!(files(&local), before);
    assert_eq!(h.api_mutations("a").len(), mutations);
    assert!(
        !h.inventory("a").iter().any(|item| {
            item.baseline.state == crate::inventory::models::BaselineState::Synced
                && item
                    .identity
                    .remote_id
                    .as_ref()
                    .is_some_and(|id| id.0 == top)
        }),
        "neither the copy nor the replaced reference stands for the item"
    );
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn adopting_many_references_does_not_read_the_drive_once_per_item_suite_regular() {
    if counts_other_folders() {
        return;
    }
    let seed = (0..60).fold(Seed::new(), |seed, index| {
        // Several levels: reading the ancestors of each folder would multiply with depth.
        let nested = "deep/".repeat(index % 10);
        seed.remote_file(
            &format!("docs/{nested}{index}.bin"),
            format!("{index}").as_bytes(),
        )
    });
    let mut h = Scenario::new("reconnect-volume")
        .account("a", seed)
        .launch(Mode::OnDemand)
        .await;
    h.converge("a").await;
    let before = files(&h.local("a"));
    h.reconnect("a").await;
    let requests = h.sim.log().len();
    h.start("a", Mode::OnDemand).await;
    h.converge("a").await;
    assert_eq!(files(&h.local("a")), before);
    let metadata = h.sim.log()[requests..]
        .iter()
        .filter(|entry| entry.endpoint == Endpoint::Metadata)
        .count();
    assert!(metadata < 10, "{metadata} metadata reads for 10 folders");
    let requests = h.sim.log().len() - requests;
    assert!(requests < 60, "{requests} requests for 60 references");
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn references_are_not_reported_before_the_drive_is_read_suite_regular() {
    if only_for_a_single_folder() {
        return;
    }
    let mut h = scenario("reconnect-early-report")
        .launch(Mode::OnDemand)
        .await;
    h.converge("a").await;
    h.reconnect("a").await;
    // The problems page lists every pending item whose issue is not a deferral.
    let reported = |h: &Harness| {
        h.view("a")
            .and_then(|view| view.root.clone())
            .map_or(0, |root| {
                root.pending
                    .iter()
                    .filter(|entry| {
                        matches!(
                            entry.issue.kind,
                            crate::SynchronizationIssueKind::Unsupported(_)
                        )
                    })
                    .count()
            })
    };
    // A session without the proof finishes its initial pass and associates nothing.
    let aside: Vec<_> = released(&h)
        .into_iter()
        .map(|proof| {
            let kept = h.directory.join(proof.file_name().unwrap());
            std::fs::rename(&proof, &kept).unwrap();
            (kept, proof)
        })
        .collect();
    assert_eq!(aside.len(), 1);
    h.start("a", Mode::OnDemand).await;
    h.wait_until("the initial pass of the unproven session", |h| {
        h.view("a")
            .and_then(|view| view.root.clone())
            .is_some_and(|root| root.initial.is_none() && reported(h) > 0)
    })
    .await;
    h.stop("a").await;
    for (kept, proof) in aside {
        std::fs::rename(kept, proof).unwrap();
    }
    let gate = Gate::new();
    h.inject("a", Endpoint::List, Fault::Hold(gate.clone()), None);
    h.start("a", Mode::OnDemand).await;
    gate.held().await;
    let mut early = 0;
    for _ in 0..200 {
        early = early.max(reported(&h));
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    gate.release();
    h.converge("a").await;
    assert_eq!(early, 0, "references reported before the Drive was read");
    h.finish().await;
}

/// Reconnection over a large on-demand folder; run one size per process:
/// `DRIVESYNC_SIM_FILES=1000 cargo test -p drivesync-engine reconnection_scale -- --ignored --nocapture`
/// Reports the time to project the references and the time to adopt them again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "manual scale measurement"]
async fn reconnection_scale_measurement() {
    let count: usize = std::env::var("DRIVESYNC_SIM_FILES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(100);
    // Nested folders with few files each: every level waits for its parent.
    let depth: usize = std::env::var("DRIVESYNC_SIM_DEPTH")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(10);
    let seed = (0..count).fold(Seed::new(), |seed, index| {
        let folder = index / 4;
        let branch = folder / depth;
        let nested = (0..=folder % depth)
            .map(|level| format!("level{level}/"))
            .collect::<String>();
        seed.remote_file(
            &format!("branch{branch}/{nested}file{index}.txt"),
            format!("content {index}").as_bytes(),
        )
    });
    let mut h = Scenario::new("reconnection-scale")
        .concurrency(4)
        .account("a", seed)
        .prepare()
        .await;
    let latency = std::env::var("DRIVESYNC_SIM_LATENCY_MS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    if latency > 0 {
        for endpoint in [Endpoint::Changes, Endpoint::List, Endpoint::Metadata] {
            h.inject(
                "a",
                endpoint,
                Fault::Delay(std::time::Duration::from_millis(latency)),
                None,
            );
        }
    }
    let mut elapsed = Vec::new();
    for reconnected in [false, true] {
        if reconnected {
            h.reconnect("a").await;
        }
        let before = h.sim.log().len();
        let started = std::time::Instant::now();
        eprintln!("sim-phase files={count} reconnected={reconnected}");
        h.start("a", Mode::OnDemand).await;
        while !h.converged("a") {
            assert!(started.elapsed().as_secs() < 540, "budget exhausted");
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        elapsed.push(started.elapsed().as_secs_f64());
        let mut requests = BTreeMap::<String, usize>::new();
        for entry in &h.sim.log()[before..] {
            *requests.entry(format!("{:?}", entry.endpoint)).or_default() += 1;
        }
        eprintln!("sim-requests {requests:?}");
    }
    eprintln!(
        "sim-result files={count} projected={:.1}s adopted={:.1}s",
        elapsed[0], elapsed[1]
    );
    h.finish().await;
}

/// Local files the new connection cannot pair stop being reported once they are gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn unpaired_files_are_reported_only_while_they_exist_suite_regular() {
    const DROPBOX: &str = "application/vnd.drivesync.document";
    for (service, mime, gone, occupied) in [
        (Service::Dropbox, DROPBOX, "gone.gdoc", "doc.gdoc"),
        (Service::Google, DOCUMENT, "gone", "doc"),
    ] {
        let mut h = Scenario::new("reconnect-unpaired")
            .service(service)
            .account(
                "a",
                Seed::new()
                    .remote_file("tree/kept.txt", b"kept")
                    .native_file(&format!("tree/{gone}"), mime)
                    .native_file(&format!("tree/{occupied}"), mime),
            )
            .launch(Mode::Configured)
            .await;
        h.converge("a").await;
        h.reconnect("a").await;
        // A document deleted meanwhile, and a file that took the name of another one.
        h.remote("a")
            .trash(&h.remote_id("a", &format!("tree/{gone}")));
        let unpaired = ["tree/gone.dsgdoc".to_owned(), format!("tree/{occupied}")];
        h.local("a").write(&unpaired[1], b"another file");
        let reported = |h: &Harness| -> Vec<_> {
            h.view("a")
                .and_then(|view| view.root.clone())
                .map_or_else(Vec::new, |root| {
                    root.pending
                        .iter()
                        .filter(|entry| {
                            matches!(
                                entry.issue.kind,
                                crate::SynchronizationIssueKind::Unsupported(_)
                            )
                        })
                        .filter_map(|entry| entry.item.local_path.clone())
                        .collect()
                })
        };
        h.start("a", Mode::Configured).await;
        h.wait_until("both files to be reported", |h| {
            let reported = reported(h);
            unpaired.iter().all(|path| {
                reported
                    .iter()
                    .any(|found| found.as_os_str() == path.as_str())
            })
        })
        .await;
        let mutations = h.api_mutations("a").len();
        for (index, path) in unpaired.iter().enumerate() {
            let outside = h.directory.join(format!("outside-{index}"));
            std::fs::rename(h.local("a").path(path), outside).unwrap();
        }
        h.converge("a").await;
        assert!(reported(&h).is_empty());
        assert_eq!(h.api_mutations("a").len(), mutations);
        assert!(h.local("a").exists("tree/doc.dsgdoc"));
        h.finish().await;
    }
}

/// Entries that another remote folder left in the local folder of `a`, for its current pair.
async fn leftovers(h: &Harness) -> usize {
    h.engine
        .items_of_other_remote_folders(h.acct("a").request())
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_folder_that_held_another_remote_folder_is_recognized_suite_regular() {
    for service in [Service::Google, Service::Dropbox, Service::OneDrive] {
        let mut h = Scenario::new("remote-folder-mix")
            .service(service)
            .account(
                "a",
                Seed::new()
                    .remote_file("part/report.pdf", b"remote content")
                    .remote_file("part/deep/notes.txt", b"notes")
                    .remote_file("other.txt", b"outside the first folder"),
            )
            .prepare()
            .await;
        let whole = h.remote_root("a");
        let part = h.remote_id("a", "part");
        // Files that DriveSync never synchronized are not leftovers.
        h.local("a").write("own.txt", b"mine");
        assert_eq!(leftovers(&h).await, 0, "{service:?}");

        h.set_remote_root("a", &part);
        h.start("a", Mode::OnDemand).await;
        h.converge("a").await;
        assert_eq!(leftovers(&h).await, 0, "{service:?}: same pair");
        h.set_remote_root("a", &whole);
        assert_eq!(leftovers(&h).await, 3, "{service:?}: while it still runs");

        // The case that motivated the check: a new connection chooses the whole service.
        h.reconnect("a").await;
        assert_eq!(leftovers(&h).await, 3, "{service:?}");
        h.set_remote_root("a", &part);
        assert_eq!(leftovers(&h).await, 0, "{service:?}: the former pair again");
        h.set_remote_root("a", &whole);
        for entry in std::fs::read_dir(h.local("a").path("")).unwrap() {
            let entry = entry.unwrap();
            if entry.file_name() != ".drivesync" && entry.file_name() != "own.txt" {
                h.local("a").remove(entry.file_name().to_str().unwrap());
            }
        }
        assert_eq!(leftovers(&h).await, 1, "{service:?}: one entry left");
        h.local("a").remove("own.txt");
        assert_eq!(leftovers(&h).await, 0, "{service:?}: emptied by the user");
        h.finish().await;
    }
}
