use super::*;
use crate::detectors::observation::scanner::tests::Sandbox;
fn snapshot(observer: &mut LocalObserver) -> Vec<Arc<LocalObservation>> {
    std::mem::take(&mut observer.latest)
}
fn paths(entries: &[Arc<LocalObservation>]) -> Vec<&str> {
    entries
        .iter()
        .map(|entry| entry.path.as_ref().unwrap().to_str().unwrap())
        .collect()
}

#[test]
fn completed_scan_counts_remain_available_after_traversal_children_retire() {
    use crate::detectors::activity as telemetry;
    let s = Sandbox::new();
    std::fs::write(s.0.join("file"), b"content").unwrap();
    let mut observer = LocalObserver::new(
        Scanner::open(
            s.0.clone(),
            SyncRootId("scope".into()),
            &crate::ProviderId("google".into()),
        )
        .unwrap(),
    );
    let channel = telemetry::ActivityChannel::with_diagnostics(
        telemetry::Scope {
            account: crate::AccountId("account".into()),
            root: SyncRootId("scope".into()),
        },
        false,
    );
    let session = channel.open(telemetry::Source::Local);
    let root = session.publisher().begin(
        telemetry::Origin::Local,
        None,
        telemetry::Phase::Prepare,
        telemetry::State::Running,
        telemetry::Details::default(),
    );
    let observing = root.child(
        telemetry::Phase::Observe,
        telemetry::State::Running,
        telemetry::Details::default(),
    );
    observer
        .poll(&CancellationToken::new(), Some(&observing))
        .unwrap();
    let progress = observer.progress();
    observing.finish(telemetry::State::Complete);
    root.transition(telemetry::State::Running, || progress);
    let _idle = root.child(
        telemetry::Phase::Idle,
        telemetry::State::Waiting(telemetry::Wait::Refresh),
        telemetry::Details::default(),
    );
    let snapshot = channel.inbox().snapshot();
    assert!(snapshot
        .current
        .iter()
        .all(|a| a.phase != telemetry::Phase::Traverse));
    let retained = snapshot
        .current
        .iter()
        .find(|a| a.id == root.reference().unwrap().id)
        .unwrap();
    assert_eq!(
        retained
            .details
            .progress
            .iter()
            .flatten()
            .find(|p| p.unit == telemetry::Unit::EntriesVisited)
            .unwrap()
            .completed,
        1
    );
}
#[test]
fn every_complete_round_reports_the_current_tree() {
    let s = Sandbox::new();
    std::fs::write(s.0.join("file"), b"original").unwrap();
    std::fs::write(s.0.join("kept"), b"kept").unwrap();
    let mut observer = LocalObserver::new(
        Scanner::open(
            s.0.clone(),
            SyncRootId("scope".into()),
            &crate::ProviderId("google".into()),
        )
        .unwrap(),
    );
    let token = CancellationToken::new();
    observer.poll(&token, None).unwrap();
    let first = snapshot(&mut observer);
    assert_eq!(paths(&first), ["file", "kept"]);
    std::fs::write(s.0.join("file"), b"changed").unwrap();
    observer.poll(&token, None).unwrap();
    let changed = snapshot(&mut observer);
    assert_ne!(changed[0].checksum, first[0].checksum);
    std::fs::rename(s.0.join("file"), s.0.join("renamed")).unwrap();
    let coverage = observer.poll(&token, None).unwrap();
    assert_eq!(coverage, ObservationCoverage::Complete);
    assert_eq!(paths(&snapshot(&mut observer)), ["kept", "renamed"]);
}
#[test]
fn unchanged_entries_stay_shared_with_the_delivered_read() {
    let s = Sandbox::new();
    std::fs::write(s.0.join("file"), b"original").unwrap();
    std::fs::write(s.0.join("kept"), b"kept").unwrap();
    let mut observer = LocalObserver::new(
        Scanner::open(
            s.0.clone(),
            SyncRootId("scope".into()),
            &crate::ProviderId("google".into()),
        )
        .unwrap(),
    );
    let token = CancellationToken::new();
    observer.poll(&token, None).unwrap();
    let delivered = snapshot(&mut observer);
    let shared = |observer: &LocalObserver, path: &str| {
        let held = &observer.previous.as_ref().unwrap()[std::path::Path::new(path)];
        delivered.iter().any(|entry| Arc::ptr_eq(entry, held))
    };
    assert!(shared(&observer, "file") && shared(&observer, "kept"));
    // A failed round forces the next one to read the whole tree again.
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(observer.poll(&cancelled, None).is_err());
    std::fs::write(s.0.join("file"), b"changed").unwrap();
    observer.poll(&token, None).unwrap();
    assert!(!shared(&observer, "file"));
    assert!(shared(&observer, "kept"));
}
#[test]
fn a_failed_round_reports_nothing_and_recovery_reads_the_whole_tree() {
    let s = Sandbox::new();
    std::fs::write(s.0.join("file"), b"original").unwrap();
    std::fs::write(s.0.join("kept"), b"kept").unwrap();
    let mut observer = LocalObserver::new(
        Scanner::open(
            s.0.clone(),
            SyncRootId("scope".into()),
            &crate::ProviderId("google".into()),
        )
        .unwrap(),
    );
    let token = CancellationToken::new();
    observer.poll(&token, None).unwrap();
    snapshot(&mut observer);
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(observer.poll(&cancelled, None).is_err());
    assert!(snapshot(&mut observer).is_empty());
    std::fs::remove_file(s.0.join("file")).unwrap();
    let coverage = observer.poll(&token, None).unwrap();
    assert_eq!(coverage, ObservationCoverage::Complete);
    assert_eq!(paths(&snapshot(&mut observer)), ["kept"]);
}
#[test]
fn an_expanded_budget_round_is_retrying_until_a_complete_read() {
    let s = Sandbox::new();
    std::fs::write(s.0.join("one"), b"a").unwrap();
    std::fs::write(s.0.join("two"), b"b").unwrap();
    let mut scanner = Scanner::open(
        s.0.clone(),
        SyncRootId("scope".into()),
        &crate::ProviderId("google".into()),
    )
    .unwrap();
    scanner.max_items = 1;
    let mut observer = LocalObserver::new(scanner);
    let token = CancellationToken::new();
    let coverage = observer.poll(&token, None).unwrap();
    assert_eq!(coverage, ObservationCoverage::Partial);
    assert!(observer.retrying(), "an expanded budget is re-read");
    let coverage = observer.poll(&token, None).unwrap();
    assert_eq!(coverage, ObservationCoverage::Complete);
    assert!(!observer.retrying());
}

#[test]
fn replacement_rename_survives_a_partial_scan() {
    let s = Sandbox::new();
    let original = s.0.join("doc.txt");
    let temporary = s.0.join("tmp");
    std::fs::write(&original, b"original").unwrap();
    let mut scanner = Scanner::open(
        s.0.clone(),
        SyncRootId("scope".into()),
        &crate::ProviderId("dropbox".into()),
    )
    .unwrap();
    scanner.max_items = 1;
    let mut observer = LocalObserver::new(scanner);
    let token = CancellationToken::new();
    assert_eq!(
        observer.poll(&token, None).unwrap(),
        ObservationCoverage::Complete
    );
    assert!(observer.event_fd().is_some());

    // Force an incomplete traversal between the editor's save and the user's rename.
    std::fs::write(&temporary, b"edited").unwrap();
    std::fs::rename(temporary, &original).unwrap();
    std::fs::write(s.0.join("extra"), b"extra").unwrap();
    assert_eq!(
        observer.poll(&token, None).unwrap(),
        ObservationCoverage::Partial
    );
    std::fs::rename(original, s.0.join("named.txt")).unwrap();
    assert_eq!(
        observer.poll(&token, None).unwrap(),
        ObservationCoverage::Complete
    );
    let named = &observer.previous.as_ref().unwrap()[std::path::Path::new("named.txt")];
    assert_eq!(
        named.origins.as_deref().and_then(|paths| paths.last()),
        Some(&Path::from("doc.txt"))
    );
}
