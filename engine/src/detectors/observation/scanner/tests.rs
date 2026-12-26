use super::*;
use sha2::{Digest, Sha256};
use std::{
    os::unix::fs::symlink,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
pub(in crate::detectors) struct Sandbox(pub PathBuf);
impl Sandbox {
    pub(in crate::detectors) fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "drivesync-sources-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
#[test]
fn scanner_preserves_bytes_hashes_and_ignores_internal_artifacts_without_following_links() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let s = Sandbox::new();
    std::fs::create_dir(s.0.join("nested")).unwrap();
    std::fs::write(s.0.join("nested/file"), b"abc").unwrap();
    std::fs::write(s.0.join("nested/.~lock.file#"), b"editor lock").unwrap();
    std::fs::create_dir(s.0.join(".drivesync")).unwrap();
    let trash =
        s.0.join(".drivesync-trash-0123456789abcdef0123456789abcdef");
    std::fs::create_dir(&trash).unwrap();
    std::fs::write(trash.join("retained"), b"hidden").unwrap();
    std::fs::write(s.0.join(".drivesync/secret"), b"hidden").unwrap();
    std::fs::write(s.0.join(".drivesync-transfer-private"), b"hidden").unwrap();
    let bytes = PathBuf::from(OsString::from_vec(vec![0xff]));
    std::fs::write(s.0.join(&bytes), b"bytes").unwrap();
    symlink("/etc", s.0.join("link")).unwrap();
    let scan = Scanner::open(
        s.0.clone(),
        SyncRootId("scope".into()),
        &crate::ProviderId("google".into()),
    )
    .unwrap()
    .scan(&CancellationToken::new())
    .unwrap();
    assert_eq!(scan.coverage, ObservationCoverage::Complete);
    assert!(
        matches!(&scan.entries[&PathBuf::from("nested/file")].capabilities, Evidence::Known(c) if c.can_rename == Evidence::Known(true))
    );
    assert_eq!(scan.entries.len(), 4);
    assert!(scan.entries.contains_key(&bytes));
    assert_eq!(
        scan.entries[&PathBuf::from("link")].kind,
        Evidence::Known(FileKind::Symlink)
    );
    assert!(!scan.entries.contains_key(&PathBuf::from("link/passwd")));
    assert_eq!(
        scan.entries[&PathBuf::from("nested/file")].checksum,
        Evidence::Known(Checksum {
            algorithm: "sha256".into(),
            value: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into()
        })
    );
    assert_eq!(std::fs::read(s.0.join("nested/file")).unwrap(), b"abc");
}
#[test]
fn cancellation_limits_and_replaced_roots_never_report_complete() {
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
    let scan = scanner.scan(&CancellationToken::new()).unwrap();
    assert_eq!(scan.coverage, ObservationCoverage::Partial);
    assert_eq!(scan.issues[0].kind, ScanIssueKind::LimitReached);
    scanner.expand_limit();
    let retry = scanner.scan(&CancellationToken::new()).unwrap();
    assert_eq!(retry.coverage, ObservationCoverage::Complete);
    assert_eq!(retry.entries.len(), 2);
    let token = CancellationToken::new();
    token.cancel();
    assert!(matches!(scanner.scan(&token), Err(ScanError::Cancelled)));
    let moved = s.0.join("moved");
    let original = s.0.join("root");
    std::fs::create_dir(&original).unwrap();
    let scanner = Scanner::open(
        original.clone(),
        SyncRootId("scope".into()),
        &crate::ProviderId("google".into()),
    )
    .unwrap();
    std::fs::rename(&original, &moved).unwrap();
    std::fs::create_dir(&original).unwrap();
    assert!(matches!(
        scanner.scan(&CancellationToken::new()),
        Err(ScanError::RootChanged)
    ));
}

#[test]
fn denied_content_is_explicit_and_cannot_be_a_complete_snapshot() {
    use std::os::unix::fs::PermissionsExt;
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let s = Sandbox::new();
    std::fs::write(s.0.join("denied"), b"private").unwrap();
    std::fs::set_permissions(s.0.join("denied"), std::fs::Permissions::from_mode(0o000)).unwrap();
    let scan = Scanner::open(
        s.0.clone(),
        SyncRootId("scope".into()),
        &crate::ProviderId("google".into()),
    )
    .unwrap()
    .scan(&CancellationToken::new())
    .unwrap();
    assert_eq!(scan.coverage, ObservationCoverage::Partial);
    assert_eq!(
        scan.entries[&PathBuf::from("denied")].checksum,
        Evidence::PermissionDenied
    );
}

#[test]
#[ignore = "creates 100001 real local files to measure soft-budget recovery and memory; no Drive access"]
fn stage11_large_tree_budget_recovers_without_false_absence() {
    large_tree(None);
}

#[test]
#[ignore = "creates 100001 real local files to measure the observed scanner under load"]
fn large_tree_with_activity_preserves_the_budget_and_coverage() {
    use crate::detectors::activity::{ActivityChannel, Details, Phase, Scope, Source, State};
    let channel = ActivityChannel::with_diagnostics(
        Scope {
            account: AccountId("fixture".into()),
            root: SyncRootId("large-tree".into()),
        },
        false,
    );
    let session = channel.open(Source::Local);
    let local = session.publisher().begin(
        Source::Local.origin(),
        None,
        Phase::Observe,
        State::Running,
        Details::default(),
    );
    large_tree(Some(&local));
}

fn large_tree(activity: Option<&crate::detectors::activity::ActivityGuard>) {
    let s = Sandbox::new();
    let count = 100001usize;
    let create = std::time::Instant::now();
    for n in 0..count {
        std::fs::write(s.0.join(format!("file-{n:06}")), []).unwrap();
    }
    println!("created {count} files in {:?}", create.elapsed());
    let mut scanner = Scanner::open(
        s.0.clone(),
        SyncRootId("large-tree".into()),
        &crate::ProviderId("google".into()),
    )
    .unwrap();
    let started = std::time::Instant::now();
    let partial = scale_scan(&mut scanner, activity);
    assert_eq!(partial.coverage, ObservationCoverage::Partial);
    assert!(partial
        .issues
        .iter()
        .any(|i| i.kind == ScanIssueKind::LimitReached));
    println!(
        "soft limit: {} entries in {:?}",
        partial.entries.len(),
        started.elapsed()
    );
    drop(partial);
    assert!(scanner.expand_limit());
    let started = std::time::Instant::now();
    let complete = scale_scan(&mut scanner, activity);
    assert_eq!(complete.coverage, ObservationCoverage::Complete);
    assert_eq!(complete.entries.len(), count);
    println!(
        "recovered: {count} entries in {:?}; {}",
        started.elapsed(),
        std::fs::read_to_string("/proc/self/status")
            .unwrap()
            .lines()
            .filter(|l| l.starts_with("VmHWM:") || l.starts_with("VmRSS:"))
            .collect::<Vec<_>>()
            .join("; ")
    );
}

fn scale_scan(
    scanner: &mut Scanner,
    guard: Option<&crate::detectors::activity::ActivityGuard>,
) -> ScanResult {
    let cancel = CancellationToken::new();
    if let Some(guard) = guard {
        scanner.set_progress(Some(super::super::local::activity::scanner(guard)));
        scanner.poll(None, &cancel).unwrap()
    } else {
        scanner.scan(&cancel).unwrap()
    }
}

#[test]
fn hashes_are_reused_only_for_stable_native_file_evidence() {
    let sandbox = Sandbox::new();
    let path = sandbox.0.join("file");
    let key = StdPath::new("file");
    let cancel = CancellationToken::new();
    std::fs::write(&path, b"abc").unwrap();
    let scanner = Scanner::open(
        sandbox.0.clone(),
        SyncRootId("cache".into()),
        &crate::ProviderId("google".into()),
    )
    .unwrap();
    let scan = || scanner.scan(&cancel).unwrap().entries[key].checksum.clone();
    let cached = || scanner.hashes.borrow().get(key).unwrap().clone();

    let old = scan();
    let initial = cached();
    assert_eq!(scan(), old);
    assert_eq!(cached().checked, initial.checked);

    let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::thread::sleep(Duration::from_millis(5));
    std::fs::write(&path, b"xyz").unwrap();
    File::open(&path)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(mtime))
        .unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), mtime);
    assert_ne!(scan(), old);
    assert!(cached().checked > initial.checked);

    let before = cached();
    std::fs::write(sandbox.0.join("incoming"), b"xyz").unwrap();
    std::fs::rename(sandbox.0.join("incoming"), &path).unwrap();
    scan();
    assert_ne!(cached().stamp.1, before.stamp.1);

    scanner.hashes.borrow_mut().get_mut(key).unwrap().checked =
        Instant::now() - HASH_AUDIT_INTERVAL;
    scan();
    assert!(cached().checked.elapsed() < HASH_AUDIT_INTERVAL);
}

#[test]
fn partial_scans_do_not_carry_hash_evidence_into_recovery() {
    let sandbox = Sandbox::new();
    std::fs::write(sandbox.0.join("a"), b"abc").unwrap();
    std::fs::write(sandbox.0.join("b"), b"xyz").unwrap();
    let cancel = CancellationToken::new();
    let mut scanner = Scanner::open(
        sandbox.0.clone(),
        SyncRootId("cache".into()),
        &crate::ProviderId("google".into()),
    )
    .unwrap();
    assert_eq!(
        scanner.scan(&cancel).unwrap().coverage,
        ObservationCoverage::Complete
    );
    assert_eq!(scanner.hashes.borrow().len(), 2);
    scanner.max_items = 1;
    assert_eq!(
        scanner.scan(&cancel).unwrap().coverage,
        ObservationCoverage::Partial
    );
    assert!(scanner.hashes.borrow().is_empty());
}

#[test]
fn writes_to_an_anonymous_temporary_file_keep_the_incremental_read() {
    use std::os::unix::ffi::OsStrExt;
    let sandbox = Sandbox::new();
    std::fs::write(sandbox.0.join("a"), b"stable").unwrap();
    let cancel = CancellationToken::new();
    let scanner = Scanner::open(
        sandbox.0.clone(),
        SyncRootId("watched".into()),
        &crate::ProviderId("google".into()),
    )
    .unwrap();
    let initial = scanner.poll(None, &cancel).unwrap();
    let started = || scanner.watcher.borrow().as_ref().unwrap().started;
    let original_watch = started();
    let root = std::ffi::CString::new(sandbox.0.as_os_str().as_bytes()).unwrap();
    let fd = unsafe {
        libc::open(
            root.as_ptr(),
            libc::O_TMPFILE | libc::O_RDWR | libc::O_CLOEXEC,
            0o600,
        )
    };
    if fd < 0 {
        // The filesystem cannot create anonymous files, so it cannot report them either.
        return;
    }
    let mut scratch = unsafe { <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(fd) };
    std::io::Write::write_all(&mut scratch, b"scratch").unwrap();
    drop(scratch);
    let after = scanner.poll(Some(&initial.entries), &cancel).unwrap();
    assert_eq!(started(), original_watch, "a full read was started");
    assert_eq!(after.coverage, ObservationCoverage::Complete);
    assert_eq!(after.entries, initial.entries);
}

#[test]
fn native_events_recheck_dirty_files_and_rebuild_on_directory_changes() {
    let sandbox = Sandbox::new();
    std::fs::create_dir(sandbox.0.join("folder")).unwrap();
    std::fs::write(sandbox.0.join("folder/a"), b"before").unwrap();
    std::fs::write(sandbox.0.join("b"), b"stable").unwrap();
    let cancel = CancellationToken::new();
    let scanner = Scanner::open(
        sandbox.0.clone(),
        SyncRootId("watched".into()),
        &crate::ProviderId("google".into()),
    )
    .unwrap();
    let initial = scanner.poll(None, &cancel).unwrap();
    let started = || scanner.watcher.borrow().as_ref().unwrap().started;
    let original_watch = started();
    let untouched = scanner.hashes.borrow()[StdPath::new("b")].checked;
    let again = scanner.poll(Some(&initial.entries), &cancel).unwrap();
    assert_eq!(started(), original_watch);
    assert_eq!(again.entries, initial.entries);

    std::fs::write(sandbox.0.join("folder/a"), b"temporary").unwrap();
    std::fs::write(sandbox.0.join("folder/a"), b"after").unwrap();
    let updated = scanner.poll(Some(&again.entries), &cancel).unwrap();
    assert_eq!(started(), original_watch);
    assert_eq!(
        scanner.hashes.borrow()[StdPath::new("b")].checked,
        untouched
    );
    assert_eq!(
        updated.entries[StdPath::new("b")],
        again.entries[StdPath::new("b")]
    );
    assert_eq!(
        updated.entries[StdPath::new("folder/a")].checksum,
        Evidence::Known(Checksum {
            algorithm: "sha256".into(),
            value: format!("{:x}", Sha256::digest(b"after")),
        })
    );

    std::fs::rename(sandbox.0.join("folder/a"), sandbox.0.join("moved")).unwrap();
    let moved = scanner.poll(Some(&updated.entries), &cancel).unwrap();
    assert_eq!(started(), original_watch);
    assert_eq!(moved.coverage, ObservationCoverage::Complete);
    assert!(moved.entries.contains_key(StdPath::new("moved")));
    assert!(!moved.entries.contains_key(StdPath::new("folder/a")));

    // A new directory is read and watched on its own, without a full rescan.
    std::fs::create_dir_all(sandbox.0.join("new-directory/inner")).unwrap();
    std::fs::write(sandbox.0.join("new-directory/inner/c"), b"c").unwrap();
    let changed_tree = scanner.poll(Some(&moved.entries), &cancel).unwrap();
    assert_eq!(started(), original_watch);
    assert_eq!(changed_tree.coverage, ObservationCoverage::Complete);
    for path in [
        "new-directory",
        "new-directory/inner",
        "new-directory/inner/c",
    ] {
        assert!(
            changed_tree.entries.contains_key(StdPath::new(path)),
            "{path}"
        );
    }
    std::fs::write(sandbox.0.join("new-directory/inner/d"), b"d").unwrap();
    let inside = scanner.poll(Some(&changed_tree.entries), &cancel).unwrap();
    assert_eq!(started(), original_watch);
    assert!(inside
        .entries
        .contains_key(StdPath::new("new-directory/inner/d")));

    // Removing or renaming a known directory still rebuilds the whole tree.
    std::fs::rename(sandbox.0.join("new-directory"), sandbox.0.join("renamed")).unwrap();
    let renamed = scanner.poll(Some(&inside.entries), &cancel).unwrap();
    assert!(started() > original_watch);
    assert!(renamed
        .entries
        .contains_key(StdPath::new("renamed/inner/d")));
    assert!(!renamed.entries.contains_key(StdPath::new("new-directory")));
}

#[test]
fn a_file_moved_while_it_is_read_is_never_reported_as_missing() {
    let sandbox = Sandbox::new();
    let at = |path: &str| sandbox.0.join(path);
    for folder in ["d", "t"] {
        std::fs::create_dir(at(folder)).unwrap();
    }
    std::fs::write(at("d/doc"), b"first").unwrap();
    let cancel = CancellationToken::new();
    let mut scanner = Scanner::open(
        sandbox.0.clone(),
        SyncRootId("watched".into()),
        &crate::ProviderId("google".into()),
    )
    .unwrap();
    let initial = scanner.poll(None, &cancel).unwrap();
    // Reported first, so the save is read after the file already left.
    std::fs::write(at("a"), b"a").unwrap();
    std::fs::write(at("d/.tmp"), b"second").unwrap();
    std::fs::rename(at("d/.tmp"), at("d/doc")).unwrap();
    let (from, to) = (at("d/doc"), at("t/doc"));
    scanner.set_progress(Some(Box::new(move |event| {
        if matches!(event, activity::Event::Position(path, _) if path == StdPath::new("a"))
            && from.exists()
        {
            std::fs::rename(&from, &to).unwrap();
        }
    })));
    let scan = scanner.poll(Some(&initial.entries), &cancel).unwrap();
    assert!(!scan.entries.contains_key(StdPath::new("d/doc")));
    let moved = &scan.entries[StdPath::new("t/doc")];
    assert!(moved
        .origins
        .iter()
        .flat_map(|origins| origins.iter())
        .any(|origin| origin == StdPath::new("d/doc")));
}

#[test]
fn a_folder_filled_before_it_is_watched_is_reported_as_it_is() {
    for known in [false, true] {
        let sandbox = Sandbox::new();
        let folder = sandbox.0.join("folder");
        let cancel = CancellationToken::new();
        let mut scanner = Scanner::open(
            sandbox.0.clone(),
            SyncRootId("watched".into()),
            &crate::ProviderId("google".into()),
        )
        .unwrap();
        let initial = known.then(|| scanner.poll(None, &cancel).unwrap().entries);
        std::fs::create_dir(&folder).unwrap();
        // The first report comes after the entry of the folder was read and before its watch.
        let file = folder.join("file");
        scanner.set_progress(Some(Box::new(move |event| {
            if matches!(event, activity::Event::Position(path, _) if path == StdPath::new("folder"))
                && !file.exists()
            {
                std::thread::sleep(Duration::from_millis(5));
                std::fs::write(&file, b"new").unwrap();
            }
        })));
        let scan = scanner.poll(initial.as_ref(), &cancel).unwrap();
        assert_eq!(scan.coverage, ObservationCoverage::Complete);
        assert!(scan.entries.contains_key(StdPath::new("folder/file")));
        let entry = &scan.entries[StdPath::new("folder")];
        let current = std::fs::metadata(&folder).unwrap();
        assert_eq!(entry.modified_at, modified_at(&current), "known: {known}");
        assert_eq!(entry.changed_at, changed_at(&current), "known: {known}");
    }
}

#[test]
fn large_checksum_reports_each_read_before_eof_and_can_be_cancelled_during_hashing() {
    use std::sync::{Arc, Mutex};
    let sandbox = Sandbox::new();
    let total = 2 * 1024 * 1024;
    std::fs::File::create(sandbox.0.join("large-file"))
        .unwrap()
        .set_len(total)
        .unwrap();
    let mut scanner = Scanner::open(
        sandbox.0.clone(),
        SyncRootId("scope".into()),
        &crate::ProviderId("google".into()),
    )
    .unwrap();
    let observed = Arc::new(Mutex::new(Vec::new()));
    let progress = observed.clone();
    scanner.set_progress(Some(Box::new(move |event| match event {
        activity::Event::ChecksumStart { path, total } => {
            assert_eq!(path, StdPath::new("large-file"));
            progress.lock().unwrap().push((0, total));
        }
        activity::Event::ChecksumBytes(bytes) => progress.lock().unwrap().push((1, bytes)),
        activity::Event::ChecksumEnd(result) => {
            result.unwrap();
            progress.lock().unwrap().push((2, 0));
        }
        _ => {}
    })));
    let result = scanner.poll(None, &CancellationToken::new()).unwrap();
    assert_eq!(result.coverage, ObservationCoverage::Complete);
    let bytes = observed.lock().unwrap();
    assert_eq!(bytes.first(), Some(&(0, total)));
    assert_eq!(bytes[1], (1, 65536));
    assert!(bytes
        .windows(2)
        .filter(|pair| pair[0].0 == 1 && pair[1].0 == 1)
        .all(|pair| pair[0].1 < pair[1].1));
    assert_eq!(bytes[bytes.len() - 2], (1, total));
    assert_eq!(bytes.last(), Some(&(2, 0)));
    assert_eq!(
        result.entries[&PathBuf::from("large-file")].checksum,
        Evidence::Known(Checksum {
            algorithm: "sha256".into(),
            value: format!("{:x}", Sha256::digest(vec![0; total as usize])),
        })
    );

    let cancel = CancellationToken::new();
    let inside_read = cancel.clone();
    scanner.set_progress(Some(Box::new(move |event| match event {
        activity::Event::ChecksumBytes(bytes) => {
            assert!(bytes < total);
            inside_read.cancel();
        }
        activity::Event::ChecksumEnd(result) => assert_eq!(result, Err(ScanError::Cancelled)),
        _ => {}
    })));
    scanner.hashes.take();
    assert!(matches!(
        scanner.poll(None, &cancel),
        Err(ScanError::Cancelled)
    ));
}

#[test]
#[ignore = "benchmarks a 64 MiB SHA-256 scan in the local test fixture"]
fn benchmark_checksum_with_optional_activity() {
    use crate::detectors::activity::{ActivityChannel, Details, Phase, Scope, Source, State};
    let sandbox = Sandbox::new();
    let total = 64 * 1024 * 1024;
    std::fs::File::create(sandbox.0.join("large-file"))
        .unwrap()
        .set_len(total)
        .unwrap();
    let scope = SyncRootId("benchmark-checksum".into());
    let channel = ActivityChannel::with_diagnostics(
        Scope {
            account: AccountId("fixture".into()),
            root: scope.clone(),
        },
        false,
    );
    let session = channel.open(Source::Local);
    let guard = session.publisher().begin(
        Source::Local.origin(),
        None,
        Phase::Observe,
        State::Running,
        Details::default(),
    );
    let observed = std::env::var_os("DRIVESYNC_BENCH_ACTIVITY").is_some_and(|value| value == "1");
    let mut scanner = Scanner::open(
        sandbox.0.clone(),
        scope,
        &crate::ProviderId("google".into()),
    )
    .unwrap();
    let start = Instant::now();
    let result = scale_scan(&mut scanner, observed.then_some(&guard));
    assert_eq!(result.coverage, ObservationCoverage::Complete);
    assert!(matches!(
        result.entries[&PathBuf::from("large-file")].checksum,
        Evidence::Known(_)
    ));
    println!(
        "checksum bytes={total} observed={observed} duration={:?} {}",
        start.elapsed(),
        peak_memory()
    );
}

pub(crate) fn peak_memory() -> String {
    std::fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find(|line| line.starts_with("VmHWM:"))
        .unwrap()
        .to_owned()
}

#[test]
fn unknown_provider_cannot_collect_google_digests() {
    let sandbox = Sandbox::new();
    assert!(matches!(
        Scanner::open(
            sandbox.0.clone(),
            SyncRootId("scope".into()),
            &ProviderId("unknown".into())
        ),
        Err(ScanError::Unavailable)
    ));
}

fn marked(directory: &std::path::Path, token: &[u8]) {
    std::fs::create_dir_all(directory.join(".drivesync")).unwrap();
    std::fs::write(directory.join(".drivesync/root-mirrored.json"), token).unwrap();
}

#[test]
fn a_native_mirror_must_hold_the_same_root_marker() {
    let admitted = Sandbox::new();
    let other = Sandbox::new();
    let root = super::root(&admitted.0).unwrap();
    let scope = SyncRootId("mirrored".into());
    marked(&admitted.0, b"token");
    // The admitted directory itself, also through a symlinked prefix.
    assert!(super::verified_mirror(&root, &admitted.0, &scope).is_some());
    let link = other.0.join("link");
    std::os::unix::fs::symlink(&admitted.0, &link).unwrap();
    assert!(super::verified_mirror(&root, &link, &scope).is_some());
    // Another directory, with no marker or a different one, is never a mirror.
    let copy = other.0.join("copy");
    std::fs::create_dir(&copy).unwrap();
    assert!(super::verified_mirror(&root, &copy, &scope).is_none());
    marked(&copy, b"other");
    assert!(super::verified_mirror(&root, &copy, &scope).is_none());
    assert!(super::verified_mirror(&root, &admitted.0, &SyncRootId("x".into())).is_none());
}

#[test]
fn notifications_from_a_native_mirror_drive_incremental_reads() {
    let sandbox = Sandbox::new();
    marked(&sandbox.0, b"token");
    std::fs::create_dir(sandbox.0.join("folder")).unwrap();
    std::fs::write(sandbox.0.join("folder/a"), b"before").unwrap();
    let cancel = CancellationToken::new();
    let mut scanner = Scanner::open(
        sandbox.0.clone(),
        SyncRootId("mirrored".into()),
        &crate::ProviderId("google".into()),
    )
    .unwrap();
    scanner.mirror =
        super::verified_mirror(&scanner.root, &sandbox.0, &SyncRootId("mirrored".into()));
    assert!(scanner.mirror.is_some());
    let initial = scanner.poll(None, &cancel).unwrap();
    assert!(scanner.event_fd().is_some());
    let started = || scanner.watcher.borrow().as_ref().unwrap().started;
    let watch = started();
    std::fs::write(sandbox.0.join("folder/a"), b"after").unwrap();
    let updated = scanner.poll(Some(&initial.entries), &cancel).unwrap();
    assert_eq!(started(), watch);
    assert_eq!(
        updated.entries[StdPath::new("folder/a")].checksum,
        Evidence::Known(Checksum {
            algorithm: "sha256".into(),
            value: format!("{:x}", Sha256::digest(b"after")),
        })
    );
}
