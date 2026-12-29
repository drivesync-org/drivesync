//! Scenario suites. Each test composes a `Scenario`, acts through `Harness`, and verifies results.
mod account_transitions;
mod accounts;
mod bidirectional;
mod both_sides;
mod clouds;
mod compare_again;
mod concurrency;
mod conflicts;
mod daily_use;
mod hidden_folders;
mod initial;
mod known_issues;
mod latency;
mod links;
mod monitoring;
mod moves;
mod native;
mod on_demand;
mod performance;
mod portal;
mod public_contract;
mod reconnection;
mod recovery;
mod reference;
mod selected_folders;
mod selected_moves;
mod stalled;
mod trades;

/// Deterministic pseudo-random content, distinct per `seed`, so a mix-up of files is detectable.
pub(super) fn bytes(seed: u8, len: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15u64 ^ u64::from(seed);
    (0..len)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as u8
        })
        .collect()
}

/// Two independent Engine processes trash the same relative filename concurrently.
#[tokio::test]
async fn concurrent_trash_scenarios_keep_files_and_metadata_separate_suite_extended() {
    super::run_parallel_isolated_trash_tests(concat!(
        module_path!(),
        "::bidirectional::remote_trash_moves_the_local_file_to_recoverable_trash_suite_regular"
    ))
    .await;
}

#[tokio::test]
async fn scenario_condition_wait_is_bounded_by_global_deadline_suite_regular() {
    let h = super::Scenario::new("deadline-never-condition")
        .prepare()
        .await;
    // Advance the existing deadline only after real filesystem initialization completes.
    tokio::time::pause();
    tokio::time::advance(
        h.remaining()
            .saturating_sub(std::time::Duration::from_millis(40)),
    )
    .await;
    let error = h
        .try_wait("condition that never becomes true", &mut |_| false)
        .await;
    assert!(error.unwrap_err().contains("global scenario deadline"));
}

#[tokio::test]
async fn later_wait_cannot_extend_an_expired_scenario_deadline_suite_regular() {
    let h = super::Scenario::new("deadline-sequential-waits")
        .prepare()
        .await;
    tokio::time::pause();
    tokio::time::advance(h.remaining() + std::time::Duration::from_millis(10)).await;
    let error = h
        .try_wait("second wait after the shared limit", &mut |_| true)
        .await;
    assert!(error.unwrap_err().contains("global scenario deadline"));
}

#[tokio::test(start_paused = true)]
async fn scenario_deadlines_are_independent_suite_regular() {
    let short =
        super::Scenario::new("deadline-short").with_timeout(std::time::Duration::from_millis(80));
    let long =
        super::Scenario::new("deadline-long").with_timeout(std::time::Duration::from_millis(400));
    tokio::time::advance(std::time::Duration::from_millis(100)).await;
    assert!(short.deadline <= tokio::time::Instant::now());
    assert!(long.deadline > tokio::time::Instant::now());
}

#[tokio::test]
async fn child_supervisor_kills_and_reaps_a_stuck_process_suite_regular() {
    let mut child = std::process::Command::new("sh")
        .args(["-c", "exec sleep 30"])
        .spawn()
        .expect("test child starts");
    let result = super::supervise_child(
        &mut child,
        tokio::time::Instant::now() + std::time::Duration::from_millis(80),
    )
    .await;
    assert!(result.unwrap_err().contains("was killed"));
    assert!(child.try_wait().unwrap().is_some());
}

#[test]
fn isolated_child_check_rejects_zero_tests_suite_regular() {
    assert!(std::panic::catch_unwind(|| {
        super::assert_child_ran_test("running 0 tests\ntest result: ok. 0 passed", "missing")
    })
    .is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn unreadable_inventory_is_unavailable_until_a_real_snapshot_can_be_read_suite_regular() {
    use sha2::{Digest, Sha256};
    let h = super::Scenario::new("inventory-observation-lock")
        .account("a", super::Seed::new())
        .launch(super::Mode::Plain)
        .await;
    h.converge("a").await;
    h.stop("a").await;
    let path = h.engine.inner.synchronization_directory.join(format!(
        "{:x}.sqlite3",
        Sha256::digest(h.acct("a").connection().0.as_bytes())
    ));
    // Readers of a write-ahead log are not held off by a writer, and the stopped Engine
    // still holds the database open, so it is made unreadable by moving it aside.
    let aside = path.with_extension("aside");
    std::fs::rename(&path, &aside).unwrap();
    assert!(h.observe_inventory("a").is_err());
    assert!(
        !h.data_converged("a"),
        "a failed read must not look like an empty converged Inventory"
    );
    assert!(h
        .violations("a")
        .iter()
        .any(|v| v.invariant == "inventory-observation-unavailable"));
    let mut attempts = 0;
    h.try_wait("Inventory becomes observable", &mut |h| {
        attempts += 1;
        let ready = h.data_converged("a");
        if attempts == 1 {
            assert!(!ready);
            std::fs::rename(&aside, &path).unwrap();
        }
        ready
    })
    .await
    .unwrap();
    assert!(attempts >= 2);
    assert!(h.violations("a").is_empty());
    assert!(h
        .trace
        .findings()
        .iter()
        .any(|finding| finding.contains("Inventory observation unavailable")));
    h.finish().await;
}

mod preferences;
mod restored_folders;

#[tokio::test]
async fn condition_cannot_succeed_after_its_individual_deadline_suite_regular() {
    let h = super::Scenario::new("late-condition").prepare().await;
    tokio::time::pause();
    let error = h
        .try_wait("late success", &mut |_| {
            // The condition itself may consume its entire budget.
            let mut advance = std::pin::pin!(tokio::time::advance(
                super::TIMEOUT + std::time::Duration::from_millis(1)
            ));
            let _ = std::future::Future::poll(
                advance.as_mut(),
                &mut std::task::Context::from_waker(std::task::Waker::noop()),
            );
            true
        })
        .await
        .unwrap_err();
    assert!(error.contains("deadline expired while evaluating"));
    tokio::time::resume();
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn blocking_condition_keeps_the_async_worker_available_suite_regular() {
    tokio::spawn(async {
        let h = super::Scenario::new("blocking-condition-worker")
            .prepare()
            .await;
        h.wait_until("worker executes during a blocking observation", |_| {
            let (sent, received) = std::sync::mpsc::channel();
            tokio::spawn(async move {
                sent.send(()).unwrap();
            });
            received
                .recv_timeout(std::time::Duration::from_secs(1))
                .expect("async worker stays available");
            true
        })
        .await;
        h.finish().await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn unreadable_material_evidence_never_counts_as_empty_convergence_suite_regular() {
    let h = super::Scenario::new("unavailable-material")
        .account("a", super::Seed::new())
        .launch(super::Mode::Plain)
        .await;
    h.converge("a").await;
    h.stop("a").await;
    let root = h.local("a").root;
    let moved = root.with_extension("temporarily-unavailable");
    std::fs::rename(&root, &moved).unwrap();
    assert!(!h.data_converged("a"));
    assert!(!h.converged("a"));
    assert!(h
        .violations("a")
        .iter()
        .any(|v| v.invariant == "observation-unavailable"));
    std::fs::rename(moved, root).unwrap();
    assert!(h.data_converged("a"));
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn unchanged_bytes_and_identity_do_not_hide_a_local_observation_change_suite_regular() {
    let h = super::Scenario::new("local-observation-fence")
        .account("a", super::Seed::new().local_file("f", b"content"))
        .launch(super::Mode::Plain)
        .await;
    h.converge("a").await;
    h.stop("a").await;
    let path = h.local("a").path("f");
    let before = std::fs::metadata(&path).unwrap().modified().unwrap();
    let audit = h
        .audit_with_boundary("a", || {
            let times =
                std::fs::FileTimes::new().set_modified(before + std::time::Duration::from_secs(1));
            std::fs::File::open(&path)
                .unwrap()
                .set_times(times)
                .unwrap();
        })
        .unwrap();
    assert!(audit
        .violations
        .iter()
        .any(|v| v.invariant == "observation-raced"));
    assert!(!audit.data_converged());
    assert!(h.data_converged("a"));
    h.finish().await;
}
