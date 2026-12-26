//! Engine-wide performance settings and automatic pause applied to running sessions.
use super::super::*;

/// Two 48 KiB files at 16 KiB/s: the second block waits for the first one's budget.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn download_limit_paces_media_without_restarting_the_session_suite_regular() {
    let first = super::bytes(1, 48 * 1024);
    let second = super::bytes(2, 48 * 1024);
    let mut h = Scenario::new("download-limit")
        .account(
            "a",
            Seed::new()
                .remote_file("first.bin", &first)
                .remote_file("second.bin", &second),
        )
        .prepare()
        .await;
    h.engine
        .set_performance(crate::PerformanceSettings {
            download_limit: std::num::NonZeroU64::new(crate::MIN_TRANSFER_LIMIT),
            ..h.engine.performance()
        })
        .unwrap();
    let started = std::time::Instant::now();
    h.start("a", Mode::Plain).await;
    h.converge("a").await;
    assert!(started.elapsed() >= Duration::from_millis(2900));
    assert_eq!(h.local("a").read("first.bin"), first);
    assert_eq!(h.local("a").read("second.bin"), second);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn invalid_settings_are_rejected_and_change_nothing_suite_regular() {
    let h = Scenario::new("invalid-performance")
        .account("a", Seed::new())
        .launch(Mode::Plain)
        .await;
    let before = h.engine.performance();
    let invalid = crate::PerformanceSettings {
        remote_check_interval: Duration::from_secs(1),
        ..before
    };
    assert!(h.engine.set_performance(invalid).is_err());
    assert_eq!(h.engine.performance(), before);
    h.finish().await;
}

fn pause(allow_explicit_downloads: bool) -> Option<crate::AutomaticPause> {
    Some(crate::AutomaticPause {
        reason: crate::PauseReason::MeteredNetwork,
        allow_explicit_downloads,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn automatic_pause_preserves_work_and_resumes_when_cleared_suite_regular() {
    let mut h = Scenario::new("automatic-pause")
        .account("a", Seed::new().remote_file("remote.txt", b"remote"))
        .prepare()
        .await;
    h.engine.set_automatic_pause(pause(true));
    h.start("a", Mode::Plain).await;
    h.wait_until("the session reports the pause without a problem", |h| {
        h.view("a").is_some_and(|view| {
            view.state.summary == crate::sync_view::Summary::Paused
                && view.state.paused == Some(crate::PauseReason::MeteredNetwork)
                && !view.state.attention.has_problem()
        })
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!h.local("a").exists("remote.txt"));
    h.engine.set_automatic_pause(None);
    h.converge("a").await;
    assert_eq!(h.local("a").read("remote.txt"), b"remote");
    assert_eq!(h.view("a").unwrap().state.paused, None);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn explicit_downloads_follow_the_pause_preference_suite_regular() {
    for allowed in [true, false] {
        let h = Scenario::new("pause-explicit-download")
            .account("a", Seed::new().remote_file("doc.txt", b"content"))
            .launch(Mode::OnDemand)
            .await;
        h.converge("a").await;
        h.engine.set_automatic_pause(pause(allowed));
        let row = h
            .inventory("a")
            .into_iter()
            .find(|s| s.local_path.as_deref() == Some(std::path::Path::new("doc.txt.dsync")))
            .unwrap();
        let engine = h.engine.clone();
        let account = h.acct("a").account.id.clone();
        let item = row.identity.item_id.unwrap();
        let request = tokio::spawn(async move { engine.materialize(account, item).await });
        if allowed {
            request.await.unwrap().unwrap();
            assert_eq!(h.local("a").read("doc.txt"), b"content");
        } else {
            tokio::time::sleep(Duration::from_millis(500)).await;
            assert!(!request.is_finished());
            assert!(!h.local("a").exists("doc.txt"));
            h.engine.set_automatic_pause(None);
            request.await.unwrap().unwrap();
            assert_eq!(h.local("a").read("doc.txt"), b"content");
        }
        h.finish().await;
    }
}

/// Initial on-demand synchronization of a large Drive; run one size per process:
/// `DRIVESYNC_SIM_FILES=1000 cargo test -p drivesync-engine on_demand_scale -- --ignored --nocapture`
/// Reports elapsed time, provider requests and projected placeholders.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "manual scale measurement"]
async fn on_demand_scale_measurement() {
    let files: usize = std::env::var("DRIVESYNC_SIM_FILES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(100);
    let budget = Duration::from_secs(
        std::env::var("DRIVESYNC_SIM_BUDGET")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(540),
    );
    let mut seed = Seed::new();
    for index in 0..files {
        let folder = index / 20;
        seed = seed.remote_file(
            &format!("group{}/folder{folder}/file{index}.txt", folder / 10),
            format!("content {index}").as_bytes(),
        );
    }
    let mut h = Scenario::new("on-demand-scale")
        .concurrency(4)
        .account("a", seed)
        .prepare()
        .await;
    let latency = std::env::var("DRIVESYNC_SIM_LATENCY_MS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    if latency > 0 {
        for endpoint in [
            Endpoint::StartToken,
            Endpoint::Changes,
            Endpoint::List,
            Endpoint::Metadata,
        ] {
            h.inject(
                "a",
                endpoint,
                Fault::Delay(Duration::from_millis(latency)),
                None,
            );
        }
    }
    let started = std::time::Instant::now();
    h.start("a", Mode::OnDemand).await;
    let placeholders = |h: &Harness| {
        let mut count = 0;
        let mut pending = vec![h.local("a").root.clone()];
        while let Some(directory) = pending.pop() {
            for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    pending.push(path);
                } else if path.extension().is_some_and(|ext| ext == "dsync") {
                    count += 1;
                }
            }
        }
        count
    };
    let mut converged = false;
    let mut all_projected = None;
    let mut next_report = Duration::from_secs(10);
    while started.elapsed() < budget {
        if h.converged("a") {
            converged = true;
            break;
        }
        let projected = placeholders(&h);
        if projected >= files && all_projected.is_none() {
            all_projected = Some(started.elapsed());
        }
        if started.elapsed() >= next_report {
            eprintln!(
                "sim-progress files={files} t={:.0}s placeholders={projected}",
                started.elapsed().as_secs_f64()
            );
            next_report += Duration::from_secs(10);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let elapsed = started.elapsed();
    eprintln!(
        "sim-result files={files} converged={converged} seconds={:.1} all_placeholders_at={} placeholders={} list={} changes={} metadata={} download={} start_token={}",
        elapsed.as_secs_f64(),
        all_projected.map_or("-".into(), |at| format!("{:.1}", at.as_secs_f64())),
        placeholders(&h),
        h.requests("a", Endpoint::List),
        h.requests("a", Endpoint::Changes),
        h.requests("a", Endpoint::Metadata),
        h.requests("a", Endpoint::Download),
        h.requests("a", Endpoint::StartToken),
    );
    let mut targets = std::collections::BTreeMap::<String, usize>::new();
    for entry in h.sim.log() {
        if entry.endpoint == Endpoint::Metadata {
            let id = entry
                .target
                .split('?')
                .next()
                .unwrap_or_default()
                .to_owned();
            *targets.entry(id).or_default() += 1;
        }
    }
    let root = format!("/files/{}", h.acct("a").remote_root);
    let root_reads = targets
        .iter()
        .filter(|(target, _)| target.ends_with(&root))
        .map(|(_, count)| count)
        .sum::<usize>();
    let mut per_item = targets
        .iter()
        .filter(|(target, _)| !target.ends_with(&root))
        .map(|(_, count)| *count)
        .collect::<Vec<_>>();
    per_item.sort_unstable();
    eprintln!(
        "sim-metadata root={root_reads} items={} per_item_median={} per_item_max={}",
        per_item.len(),
        per_item.get(per_item.len() / 2).copied().unwrap_or(0),
        per_item.last().copied().unwrap_or(0),
    );
    h.finish().await;
}

/// Memory of one on-demand account at rest, against the scale targets; one size per process:
/// `DRIVESYNC_SIM_FILES=10000 cargo test --release -p drivesync-engine memory_at_rest -- --ignored --nocapture`
///
/// The simulated Drive and the Harness share the process, and the Harness keeps diagnostics
/// that grow with run time, so the Engine's share is the live Rust heap at rest minus the
/// heap still live once the account is disconnected. Stopping is not enough: a stopped
/// session keeps its last readings. Rest starts when the assembled view was released; a
/// scope that never converges or rests fails. RSS also includes the allocator's retained
/// pages, the simulator and the test binary, never GTK. With
/// `DRIVESYNC_SIM_HEAP_LIMIT_MB` the Engine's heap at rest is asserted against that budget.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "manual scale measurement"]
async fn memory_at_rest_measurement() {
    crate::detectors::VERIFY_PARTS.store(false, std::sync::atomic::Ordering::Relaxed);
    fn rss_mb() -> f64 {
        std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|status| {
                status
                    .lines()
                    .find(|line| line.starts_with("VmRSS:"))
                    .and_then(|line| line.split_whitespace().nth(1)?.parse::<f64>().ok())
            })
            .map_or(0.0, |kb| kb / 1024.0)
    }
    let mb = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
    fn env<T: std::str::FromStr>(name: &str) -> Option<T> {
        std::env::var(name)
            .ok()
            .and_then(|value| value.parse().ok())
    }
    let files: usize = env("DRIVESYNC_SIM_FILES").unwrap_or(1000);
    let rest = Duration::from_secs(env("DRIVESYNC_SIM_REST_SECONDS").unwrap_or(60));
    let mut seed = Seed::new();
    for index in 0..files {
        let folder = index / 20;
        seed = seed.remote_file(
            &format!("group{}/folder{folder}/file{index}.txt", folder / 10),
            format!("content {index}").as_bytes(),
        );
    }
    let mut h = Scenario::new("memory-at-rest")
        .with_timeout(Duration::from_secs(2 * 3600))
        .concurrency(4)
        .account("a", seed)
        .prepare()
        .await;
    crate::performance::profile::begin();
    let started = std::time::Instant::now();
    h.start("a", Mode::OnDemand).await;
    // Each convergence check audits the whole scope; checking rarely keeps the Harness's
    // own diagnostics out of the measurement.
    while !h.converged("a") {
        assert!(
            started.elapsed() < Duration::from_secs(3600),
            "the account never converged"
        );
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    let synchronization = started.elapsed();
    let first_pass = crate::performance::profile::end();
    let account = h.acct("a").account.id.clone();
    let detectors = {
        let sessions = h.engine.inner.synchronizations.lock().await;
        std::sync::Arc::downgrade(&sessions[&account].detectors)
    };
    let holds_view = || detectors.upgrade().is_some_and(|held| held.holds_view());
    let settled = std::time::Instant::now();
    while holds_view() {
        assert!(
            settled.elapsed() < Duration::from_secs(300),
            "the assembled view was never released"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    crate::performance::profile::begin();
    tokio::time::sleep(rest).await;
    let idle = crate::performance::profile::end();
    let rss = rss_mb();
    // Read before the convergence check: it audits the whole scope, which is not rest.
    let at_rest = crate::performance::profile::live_bytes();
    assert!(!holds_view(), "the view was assembled again during rest");
    assert!(h.converged("a"), "the account left convergence during rest");
    h.stop("a").await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let stopped = crate::performance::profile::live_bytes();
    h.engine
        .disconnect_account(crate::RemoveAccountRequest {
            account_id: account.clone(),
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        detectors.upgrade().is_none() && !h.provider_remembers(&account),
        "a disconnected account is still held"
    );
    let disconnected = crate::performance::profile::live_bytes();
    let freed = |from: u64, to: u64| (from as f64 - to as f64) / (1024.0 * 1024.0);
    let engine = freed(at_rest, disconnected);
    eprintln!(
        "memory-at-rest files={files} sync_s={:.1} engine_heap_mb={:.1} \
         engine_heap_kb_per_item={:.1} freed_by_stop_mb={:.1} freed_by_disconnect_mb={:.1} \
         peak_heap_growth_mb={:.1} rss_mb={:.1} \
         idle_alloc_mb_per_min={:.1} idle_allocations_per_min={:.0}",
        synchronization.as_secs_f64(),
        engine,
        engine * 1024.0 / files.max(1) as f64,
        freed(at_rest, stopped),
        freed(stopped, disconnected),
        mb(first_pass.peak_heap_growth_bytes),
        rss,
        mb(idle.requested_bytes) * 60.0 / rest.as_secs_f64(),
        idle.allocations as f64 * 60.0 / rest.as_secs_f64(),
    );
    if let Some(limit) = env::<f64>("DRIVESYNC_SIM_HEAP_LIMIT_MB") {
        assert!(engine <= limit, "Engine heap at rest above {limit} MB");
    }
    h.finish().await;
}
