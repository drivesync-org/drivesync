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
