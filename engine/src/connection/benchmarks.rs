//! Manual, isolated real-Engine cost fixture; not a behavioral suite or a speed claim.
use super::harness::{drive::Endpoint, Fault, Harness, Mode, Scenario, Seed};
use crate::performance::profile;
use std::time::Instant;

struct Measurement {
    started: Instant,
    user_us: i64,
    system_us: i64,
    requests: usize,
    lookups: u64,
    inventory_session: u64,
}
fn usage() -> (i64, i64, i64) {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage initializes the supplied correctly sized storage on success.
    assert_eq!(
        unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) },
        0
    );
    let usage = unsafe { usage.assume_init() };
    (
        usage.ru_utime.tv_sec * 1_000_000 + usage.ru_utime.tv_usec,
        usage.ru_stime.tv_sec * 1_000_000 + usage.ru_stime.tv_usec,
        usage.ru_maxrss,
    )
}
async fn lookups(h: &Harness) -> (u64, u64) {
    let sessions = h.engine.inner.synchronizations.lock().await;
    sessions
        .values()
        .fold((0_u64, 0_u64), |(ids, total), session| {
            let snapshot = session.orchestrator.snapshot();
            (
                ids.wrapping_add(snapshot.inventory.value.session),
                total + snapshot.inventory.value.lookups.total,
            )
        })
}
impl Measurement {
    async fn begin(h: &Harness) -> Self {
        let requests = h.sim.log().len();
        let (inventory_session, lookups) = lookups(h).await;
        let (user_us, system_us, _) = usage();
        profile::begin();
        Self {
            started: Instant::now(),
            user_us,
            system_us,
            requests,
            lookups,
            inventory_session,
        }
    }
    async fn emit(self, h: &Harness, stage: &str, files: usize, workers: usize, remote: bool) {
        let counts = profile::end();
        let live = profile::live_bytes();
        let elapsed = self.started.elapsed().as_secs_f64();
        let (user, system, rss) = usage();
        let (session, total_lookups) = lookups(h).await;
        eprintln!(
            "drivesync-benchmark {}",
            serde_json::json!({
                "stage":stage,"files":files,"workers":workers,"accounts":h.labels().len(),"initial_remote":remote,
                "seconds":elapsed,"user_cpu_seconds":(user-self.user_us) as f64 / 1_000_000.0,
                "system_cpu_seconds":(system-self.system_us) as f64 / 1_000_000.0,
                "process_peak_rss_kib":rss,"rust_allocation_requests":counts.allocations,
                "rust_requested_bytes":counts.requested_bytes,"inventory_sql_statements_after_open":counts.statements,
                "inventory_select_queries_after_open":counts.queries,
                "published_inventory_lookups":if session == self.inventory_session { total_lookups.saturating_sub(self.lookups) } else { total_lookups },
                "inventory_session_replaced":session != self.inventory_session,
                "provider_requests":h.sim.log().len()-self.requests,
                "peak_rust_heap_growth_bytes":counts.peak_heap_growth_bytes,"rust_live_bytes":live,
                "context_assemblies":counts.context_assemblies,"context_files_built":counts.context_files,
                "inventory_enumerations":counts.inventory_enumerations,"inventory_rows_read":counts.inventory_rows,
                "initial_files_per_second":(stage=="initial").then_some((files * h.labels().len()) as f64 / elapsed)
            })
        );
    }
}

/// Run exactly this test in a fresh process per case, with --ignored --nocapture
/// --test-threads=1. DRIVESYNC_BENCH_FILES/WORKERS/REMOTE/ACCOUNTS select the identical input
/// and production session limit. Counters include observer/audit/background work;
/// RSS is the process lifetime peak, not a per-phase allocation estimate.
#[tokio::test]
#[ignore = "manual isolated Engine cost comparison, not a behavioral scenario"]
async fn reconciliation_cost() {
    let number = |key: &str, default| {
        std::env::var(key)
            .ok()
            .map_or(default, |v| v.parse::<usize>().unwrap())
    };
    let files = number("DRIVESYNC_BENCH_FILES", 16);
    let workers = number("DRIVESYNC_BENCH_WORKERS", 1);
    let accounts = number("DRIVESYNC_BENCH_ACCOUNTS", 1);
    assert!(accounts > 0);
    let remote = std::env::var_os("DRIVESYNC_BENCH_REMOTE").is_some_and(|v| v == "1");
    assert!(files > 0);
    let payload = vec![b'x'; 1024];
    let seed = (0..files).fold(Seed::new(), |seed, i| {
        let name = format!("tree/file-{i}.bin");
        if remote {
            seed.remote_file(&name, &payload)
        } else {
            seed.local_file(&name, &payload)
        }
    });
    let mut scenario = Scenario::new("reconciliation-cost").concurrency(workers);
    for index in 0..accounts {
        scenario = scenario.account(&format!("account-{index}"), seed.clone());
    }
    let mut h = scenario.prepare().await;
    let labels = h.labels();
    let measurement = Measurement::begin(&h).await;
    for label in &labels {
        h.start(label, Mode::Plain).await;
    }
    for label in &labels {
        h.converge(label).await;
    }
    measurement
        .emit(&h, "initial", files, workers, remote)
        .await;
    let identities: Vec<_> = labels
        .iter()
        .map(|label| {
            (
                h.remote_id(label, "tree"),
                h.remote_id(label, "tree/file-0.bin"),
            )
        })
        .collect();
    let measurement = Measurement::begin(&h).await;
    for label in &labels {
        h.local(label).rename("tree", "renamed");
    }
    for (label, (parent, first)) in labels.iter().zip(&identities) {
        h.converge(label).await;
        assert_eq!(&h.remote_id(label, "renamed"), parent);
        assert_eq!(&h.remote_id(label, "renamed/file-0.bin"), first);
    }
    measurement
        .emit(&h, "subtree_rename", files, workers, remote)
        .await;
    let measurement = Measurement::begin(&h).await;
    for label in &labels {
        h.local(label).write("renamed/file-0.bin", b"incremental");
    }
    for (label, (_, first)) in labels.iter().zip(&identities) {
        h.converge(label).await;
        assert_eq!(h.remote(label).read(first), b"incremental");
    }
    measurement
        .emit(&h, "incremental", files, workers, remote)
        .await;
    let faults = h.faults_hit(&labels[0]);
    h.inject(&labels[0], Endpoint::Changes, Fault::Status(503), Some(1));
    let measurement = Measurement::begin(&h).await;
    h.refresh(&labels[0]).await;
    h.wait_until("provider outage observed", |h| {
        h.faults_hit(&labels[0]) > faults
    })
    .await;
    for label in &labels {
        h.converge(label).await;
    }
    measurement
        .emit(&h, "provider_reconnect", files, workers, remote)
        .await;
    let measurement = Measurement::begin(&h).await;
    h.restart_engine().await;
    for label in &labels {
        h.converge(label).await;
    }
    measurement.emit(&h, "reopen", files, workers, remote).await;
    // New remote objects become placeholders under the ordinary public policy route.
    for label in &labels {
        h.stop(label).await;
        h.start(label, Mode::OnDemand).await;
        for index in 0..files {
            h.remote(label).create_file(
                &h.acct(label).remote_root,
                &format!("material-{index}.bin"),
                &payload,
            );
        }
    }
    for label in &labels {
        h.converge(label).await;
    }
    let measurement = Measurement::begin(&h).await;
    let mut requests = tokio::task::JoinSet::new();
    let mut materializations = 0;
    for label in &labels {
        for row in h.inventory(label).into_iter().filter(|row| {
            row.local_path
                .as_ref()
                .is_some_and(|path| path.extension().is_some_and(|ext| ext == "dsync"))
        }) {
            materializations += 1;
            let engine = h.engine.clone();
            let account = h.acct(label).account.id.clone();
            requests.spawn(async move {
                engine
                    .materialize(account, row.identity.item_id.unwrap())
                    .await
            });
        }
    }
    assert_eq!(materializations, files * accounts);
    while let Some(result) = requests.join_next().await {
        result.unwrap().unwrap();
    }
    for label in &labels {
        h.converge(label).await;
    }
    measurement
        .emit(&h, "materialization", files, workers, remote)
        .await;
    for label in &labels {
        for index in 0..files {
            assert_eq!(
                h.local(label).read(&format!("material-{index}.bin")),
                payload
            );
        }
    }
    h.finish().await;
}

/// Opening one small TXT placeholder in an already synchronized on-demand account.
/// Run alone in a fresh process per size, with --ignored --nocapture --test-threads=1;
/// DRIVESYNC_BENCH_FILES selects how many other items the account already holds.
/// The requested file is identical for every size, so any growth is scope-wide work.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "manual isolated Engine cost comparison, not a behavioral scenario"]
async fn txt_materialization_cost() {
    let files = std::env::var("DRIVESYNC_BENCH_FILES")
        .ok()
        .map_or(16, |v| v.parse::<usize>().unwrap());
    let payload = vec![b'x'; 1024];
    let seed = (0..files).fold(Seed::new().remote_file("notes.txt", b"hello"), |seed, i| {
        seed.remote_file(&format!("tree/{}/file-{i}.bin", i % 64), &payload)
    });
    let h = Scenario::new("txt-materialization-cost")
        .account("a", seed)
        .launch(Mode::OnDemand)
        .await;
    h.converge("a").await;
    let measurement = Measurement::begin(&h).await;
    let target = h
        .engine
        .materialize_path(h.local("a").path("notes.txt.dsync"))
        .await
        .unwrap();
    assert_eq!(target, h.local("a").path("notes.txt"));
    measurement.emit(&h, "txt_open", files, 4, true).await;
    let measurement = Measurement::begin(&h).await;
    h.converge("a").await;
    measurement.emit(&h, "txt_settle", files, 4, true).await;
    assert_eq!(h.local("a").read("notes.txt"), b"hello");
    h.finish().await;
}

/// Leaves `files` items recorded as synchronized without executing one operation for each, so
/// that large scopes can be measured. The Engine reads both replicas while paused, and the
/// states it associates become the baselines that its own operations would have confirmed.
async fn record_synchronized(h: &mut Harness, files: usize) {
    use crate::inventory::models::{Baseline, BaselineState, InventorySnapshot};
    use crate::models::{Evidence, ItemId};
    h.stop("a").await;
    let directory = h.engine.inner.synchronization_directory.clone();
    let database = std::fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "sqlite3"))
        .unwrap();
    let mut database = rusqlite::Connection::open(database).unwrap();
    // A full listing is much cheaper than paging the change feed of a scope this size.
    database
        .execute("DELETE FROM inventory_remote_checkpoints", [])
        .unwrap();
    let remote = h.remote("a");
    let root = h.acct("a").remote_root.clone();
    let mut parent = String::new();
    for i in 0..files {
        let folder = i / 20;
        if i % 20 == 0 {
            parent = remote.create_folder(&root, &format!("folder{folder}"));
        }
        let content = format!("content {i}");
        remote.create_file(&parent, &format!("file{i}.txt"), content.as_bytes());
        h.local("a")
            .write(&format!("folder{folder}/file{i}.txt"), content.as_bytes());
    }
    h.engine.set_automatic_pause(Some(crate::AutomaticPause {
        reason: crate::PauseReason::MeteredNetwork,
        allow_explicit_downloads: false,
    }));
    h.start("a", Mode::Plain).await;
    let account = h.acct("a").account.id.clone();
    let expected = files + files.div_ceil(20);
    let associated = loop {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let detectors = {
            let sessions = h.engine.inner.synchronizations.lock().await;
            sessions[&account].detectors.clone()
        };
        let view = tokio::task::spawn_blocking(move || detectors.current_files().unwrap().2);
        let mut view = view.await.unwrap();
        view.retain(|file| {
            file.identity.item_id.is_none()
                && file.association_candidates.len() == 1
                && file.identity.remote_id.is_some()
        });
        if view.len() == expected {
            break view;
        }
    };
    h.stop("a").await;
    h.engine.set_automatic_pause(None);
    let transaction = database.transaction().unwrap();
    for (index, file) in associated.iter().enumerate() {
        let candidate = &file.association_candidates[0];
        let mut identity = file.identity.clone();
        identity.item_id = Some(ItemId(format!("{index:032x}")));
        identity.local_identity = candidate.local.identity.clone();
        let Evidence::Known(local) = &identity.local_identity else {
            panic!("a scanned file has an identity");
        };
        let path = candidate.local.path.clone().unwrap();
        let snapshot = InventorySnapshot {
            baseline: Baseline {
                state: BaselineState::Synced,
                local: Some(candidate.local.clone()),
                remote: Some(candidate.remote.clone()),
                confirmed_at: Some(crate::orchestrator::timestamp()),
                projection: None,
                adopted: false,
            },
            local_path: Some(path.clone()),
            pending_operations: Vec::new(),
            prior_conflict: None,
            revision: 1,
            identity: identity.clone(),
        };
        transaction
            .execute(
                "INSERT INTO inventory_items (
                    account_id, sync_root_id, item_id, remote_id, local_device_id,
                    local_inode, local_mount_id, local_path, snapshot_json, revision
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1)",
                rusqlite::params![
                    identity.account_id.0,
                    identity.sync_root_id.0,
                    identity.item_id.unwrap().0,
                    identity.remote_id.unwrap().0,
                    local.device_id.to_string(),
                    local.inode.to_string(),
                    local.mount_id.map(|id| id.to_string()),
                    path.to_str().unwrap().as_bytes(),
                    serde_json::to_string(&snapshot).unwrap(),
                ],
            )
            .unwrap();
    }
    transaction.commit().unwrap();
}

/// One changed file in an already synchronized account, locally and then remotely.
/// Run alone in a fresh process per size, with --release --ignored --nocapture
/// --test-threads=1; DRIVESYNC_BENCH_FILES selects how many other items the account holds.
/// The change is identical for every size, so any growth is scope-wide work. A stage ends
/// when the change reached the other side and the process went back to rest.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "manual isolated Engine cost comparison, not a behavioral scenario"]
async fn single_change_cost() {
    crate::detectors::VERIFY_PARTS.store(false, std::sync::atomic::Ordering::Relaxed);
    async fn rest(h: &Harness) -> Instant {
        let cpu = || {
            let (user, system, _) = usage();
            user + system
        };
        let (mut before, mut last, mut quiet) = (cpu(), Instant::now(), 0);
        while quiet < 6 {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let now = cpu();
            if now - before > 25_000 {
                (last, quiet) = (Instant::now(), 0);
            } else {
                quiet += 1;
            }
            before = now;
        }
        assert_eq!(h.view_pending("a"), 0, "the change is still pending");
        last
    }
    let files = std::env::var("DRIVESYNC_BENCH_FILES")
        .ok()
        .map_or(16, |v| v.parse::<usize>().unwrap());
    let mut h = Scenario::new("single-change-cost")
        .with_timeout(std::time::Duration::from_secs(3600))
        .concurrency(4)
        .account("a", Seed::new().remote_file("group0/notes.txt", b"zero"))
        .prepare()
        .await;
    h.start("a", Mode::Plain).await;
    h.converge("a").await;
    record_synchronized(&mut h, files).await;
    let started = Instant::now();
    h.start("a", Mode::Plain).await;
    while !h.converged("a") {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    eprintln!("reopened seconds={:.1}", started.elapsed().as_secs_f64());
    let id = h.remote_id("a", "group0/notes.txt");
    rest(&h).await;
    for round in 0..2 {
        let content = format!("edited here {round}");
        let measurement = Measurement::begin(&h).await;
        let started = Instant::now();
        h.local("a").write("group0/notes.txt", content.as_bytes());
        while h.remote("a").read(&id) != content.as_bytes() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let reached = started.elapsed();
        let settled = rest(&h).await - started;
        eprintln!("local_edit reached={reached:.2?} settled={settled:.2?}");
        measurement.emit(&h, "local_edit", files, 4, true).await;

        let content = format!("edited in the cloud {round}");
        let measurement = Measurement::begin(&h).await;
        let started = Instant::now();
        h.remote("a").modify(&id, content.as_bytes());
        h.refresh("a").await;
        while h.local("a").read("group0/notes.txt") != content.as_bytes() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let reached = started.elapsed();
        let settled = rest(&h).await - started;
        eprintln!("remote_edit reached={reached:.2?} settled={settled:.2?}");
        measurement.emit(&h, "remote_edit", files, 4, true).await;

        // A file manager asks about a file that is not synchronized while the account rests.
        let detectors = {
            let sessions = h.engine.inner.synchronizations.lock().await;
            sessions[&h.acct("a").account.id].detectors.clone()
        };
        let path = std::path::PathBuf::from(format!("group0/unknown {round}"));
        detectors.release_idle_view(std::time::Duration::ZERO);
        let measurement = Measurement::begin(&h).await;
        let started = Instant::now();
        let read = tokio::task::spawn_blocking(move || {
            detectors.current_paths(&[path].into()).unwrap().2.len()
        });
        assert_eq!(read.await.unwrap(), 0);
        eprintln!("emblem seconds={:.2?}", started.elapsed());
        measurement.emit(&h, "emblem", files, 4, true).await;
    }
    h.converge("a").await;
    h.finish().await;
}
