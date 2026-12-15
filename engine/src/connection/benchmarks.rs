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
