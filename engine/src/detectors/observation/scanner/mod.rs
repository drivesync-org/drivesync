//! Read-only descriptor-anchored local inventories. A snapshot never creates a sync baseline.
pub(super) mod activity;
mod watch;

use super::{remote::interfaces::CancellationToken, LocalObservation, ObservationCoverage};
use crate::models::*;
use crate::providers::ContentStrategy;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::Read,
    os::{
        fd::AsRawFd,
        unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::{Component, Path as StdPath, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
const MAX_ITEMS: usize = 100_000;
const MAX_DEPTH: usize = 128;
/// How long native change notifications and cached digests are trusted before a full
/// rescan re-reads the tree. Between audits, only notified paths are read again.
pub(crate) const HASH_AUDIT_INTERVAL: Duration = Duration::from_secs(10 * 60);
/// Reads made at once to follow a file that keeps moving, before its absence is reported.
const MOVE_FOLLOW_UPS: usize = 4;
type FileStamp = (u64, u64, u64, i64, i64, i64, i64);

#[derive(Clone)]
struct CachedHash {
    stamp: FileStamp,
    birth_ns: Option<u128>,
    digest: Checksum,
    representation: crate::placeholder::LocalRepresentation,
    checked: Instant,
}
/// Safe coverage failures never authorize inferred absence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScanError {
    Unavailable,
    PermissionDenied,
    RootChanged,
    Cancelled,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Bounded diagnostic categories, without raw I/O messages.
pub(crate) enum ScanIssueKind {
    Unreadable,
    Unstable,
    LimitReached,
}
#[derive(Debug, Clone)]
/// One bounded category of incomplete capture evidence.
pub(crate) struct ScanIssue {
    pub kind: ScanIssueKind,
}
/// A scoped read result. Only Complete permits comparison for missing local paths.
pub(crate) struct ScanResult {
    pub entries: BTreeMap<Path, Arc<LocalObservation>>,
    pub coverage: ObservationCoverage,
    pub issues: Vec<ScanIssue>,
}
/// Pins the configured root and rejects later path substitution.
pub(crate) struct Scanner {
    progress: Option<activity::Reporter>,
    traversal: Cell<activity::Traversal>,
    strategy: ContentStrategy,
    root: File,
    absolute: PathBuf,
    sync_root_id: Arc<SyncRootId>,
    pub(super) max_items: usize,
    hashes: RefCell<BTreeMap<Path, CachedHash>>,
    watcher: RefCell<Option<watch::Watches>>,
    /// The last watch, until a whole scan takes over the renames it saw.
    former_watcher: RefCell<Option<watch::Watches>>,
    /// Whether the read in progress no longer found a path that was known.
    vanished: Cell<bool>,
    /// The same tree on its native filesystem, when the root is a document-portal path
    /// and the sandbox can also reach it directly. Only notifications are taken from it;
    /// every read, and every identity, still comes from the admitted root.
    mirror: Option<File>,
    /// The hidden folders that are neither read nor watched.
    hidden: Option<std::sync::Arc<crate::hidden::HiddenFolders>>,
}
fn io_error(error: std::io::Error) -> ScanError {
    if error.kind() == std::io::ErrorKind::PermissionDenied {
        ScanError::PermissionDenied
    } else {
        ScanError::Unavailable
    }
}
fn open_directory(path: &StdPath) -> Result<File, ScanError> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(io_error)
}
fn descriptor(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}
fn root(path: &StdPath) -> Result<File, ScanError> {
    if !path.is_absolute() {
        return Err(ScanError::Unavailable);
    }
    let mut dir = open_directory(StdPath::new("/"))?;
    for part in path.components().skip(1) {
        let Component::Normal(name) = part else {
            return Err(ScanError::Unavailable);
        };
        dir = open_directory(&descriptor(&dir).join(name))?;
    }
    Ok(dir)
}
impl Scanner {
    /// Opens each root component without following symlinks, and pins its identity.
    pub(crate) fn open(
        path: PathBuf,
        sync_root_id: SyncRootId,
        provider: &ProviderId,
    ) -> Result<Self, ScanError> {
        let mut scanner = Self {
            strategy: ContentStrategy::for_provider(provider).ok_or(ScanError::Unavailable)?,
            progress: None,
            traversal: Cell::default(),
            root: root(&path)?,
            absolute: path,
            sync_root_id: Arc::new(sync_root_id),
            max_items: MAX_ITEMS,
            hashes: RefCell::default(),
            watcher: RefCell::default(),
            former_watcher: RefCell::default(),
            vanished: Cell::default(),
            mirror: None,
            hidden: None,
        };
        scanner.mirror = native_mirror(&scanner.root, &scanner.sync_root_id);
        crate::performance::event("local_native_mirror", scanner.mirror.is_some());
        Ok(scanner)
    }
    pub(crate) fn leaving_out(
        self,
        hidden: Option<std::sync::Arc<crate::hidden::HiddenFolders>>,
    ) -> Self {
        Self { hidden, ..self }
    }
    /// Whether this entry is a folder that the session does not synchronize.
    fn leaves_out(
        &self,
        name: &std::ffi::OsStr,
        meta: &std::fs::Metadata,
    ) -> Result<bool, ScanError> {
        match &self.hidden {
            Some(hidden) if meta.is_dir() => hidden
                .leaves_out_directory(name, &local_identity(meta))
                .map_err(|_| ScanError::Unavailable),
            _ => Ok(false),
        }
    }
    pub(super) fn set_progress(&mut self, progress: Option<activity::Reporter>) {
        self.progress = progress;
    }

    pub(super) fn traversal(&self) -> activity::Traversal {
        self.traversal.get()
    }

    fn emit(&self, event: activity::Event<'_>) {
        if let Some(report) = &self.progress {
            report(event);
        }
    }

    fn count(&self, update: impl FnOnce(&mut activity::Traversal)) {
        if self.progress.is_some() {
            let mut counts = self.traversal.get();
            update(&mut counts);
            self.traversal.set(counts);
        }
    }

    fn report(&self, path: &StdPath) {
        self.emit(activity::Event::Position(path, self.traversal.get()));
    }
    /// Raise a soft collection budget on the next complete retry; hard exhaustion remains explicit Partial.
    pub(crate) fn expand_limit(&mut self) -> bool {
        let before = self.max_items;
        self.max_items = self.max_items.saturating_mul(2).min(1_600_000);
        self.max_items > before
    }
    fn directory(&self, path: &StdPath) -> Result<File, ScanError> {
        let mut current = self.root.try_clone().map_err(io_error)?;
        for part in path.components() {
            let Component::Normal(name) = part else {
                return Err(ScanError::Unavailable);
            };
            current = open_directory(&descriptor(&current).join(name))?;
        }
        Ok(current)
    }
    pub(super) fn event_fd(&self) -> Option<File> {
        self.watcher.borrow().as_ref()?.handle()
    }

    /// Force a full read without losing renames queued since the last complete snapshot.
    fn retire_watcher(&self) {
        if let Some(watcher) = self.watcher.take() {
            self.former_watcher.replace(Some(watcher));
        }
    }

    /// Recheck data changes from a covered native watch set, or rebuild on coverage loss.
    pub(crate) fn poll(
        &self,
        previous: Option<&BTreeMap<Path, Arc<LocalObservation>>>,
        cancel: &CancellationToken,
    ) -> Result<ScanResult, ScanError> {
        if cancel.is_cancelled() {
            self.watcher.take();
            self.former_watcher.take();
            self.hashes.take();
            return Err(ScanError::Cancelled);
        }
        self.traversal.set(activity::Traversal::default());
        self.vanished.set(false);
        let read = |previous: Option<&BTreeMap<Path, Arc<LocalObservation>>>| {
            if let Some(previous) = previous {
                if let Some(scan) = self.scan_dirty(previous, cancel)? {
                    return Ok(scan);
                }
            }
            let mut scan = self.scan(cancel)?;
            if scan.coverage == ObservationCoverage::Complete {
                if let Some(previous) = previous {
                    if let Some(former) = self.former_watcher.take() {
                        let mut watcher = self.watcher.borrow_mut();
                        former.hand_over(previous, &mut scan.entries, watcher.as_mut());
                    }
                    let gone = |path| !scan.entries.contains_key(path);
                    self.vanished.set(previous.keys().any(gone));
                }
            }
            Ok(scan)
        };
        let result = read(previous).and_then(|mut scan| {
            // A file moved during the read may be missing from both folders, which looks like a
            // deletion. The notifications that arrived meanwhile tell where it went.
            for _ in 0..MOVE_FOLLOW_UPS {
                if scan.coverage != ObservationCoverage::Complete
                    || !self.vanished.take()
                    || self.watcher.borrow().is_none()
                {
                    break;
                }
                scan = read(Some(&scan.entries))?;
            }
            Ok(scan)
        });
        // A failed incremental read may already have consumed invalidations. The old
        // watch can still supply rename origins, but cannot certify unchanged paths.
        if !matches!(&result, Ok(scan) if scan.coverage == ObservationCoverage::Complete) {
            self.retire_watcher();
        }
        if let Ok(scan) = &result {
            self.count(|counts| counts.snapshot = scan.entries.len() as u64);
        }
        self.emit(activity::Event::Final(
            self.traversal.get(),
            result
                .as_ref()
                .map(|scan| scan.coverage)
                .map_err(|error| *error),
        ));
        crate::performance::event(
            "local_scan",
            (
                self.traversal.get(),
                result
                    .as_ref()
                    .map(|scan| (scan.coverage, scan.entries.len(), scan.issues.len())),
            ),
        );
        result
    }

    fn check_root(&self) -> Result<std::fs::Metadata, ScanError> {
        let actual = root(&self.absolute)?.metadata().map_err(io_error)?;
        let expected = self.root.metadata().map_err(io_error)?;
        if (expected.dev(), expected.ino()) != (actual.dev(), actual.ino()) {
            return Err(ScanError::RootChanged);
        }
        Ok(expected)
    }

    fn scan_dirty(
        &self,
        previous: &BTreeMap<Path, Arc<LocalObservation>>,
        cancel: &CancellationToken,
    ) -> Result<Option<ScanResult>, ScanError> {
        let dirty = self
            .watcher
            .borrow_mut()
            .as_mut()
            .filter(|watcher| watcher.started.elapsed() < HASH_AUDIT_INTERVAL)
            .map(|watcher| watcher.dirty(previous, self.max_items));
        let dirty = match dirty {
            Some(Ok(dirty)) => dirty,
            Some(Err(watch::Rebuild::Coverage)) => {
                self.hashes.take();
                self.emit(activity::Event::Rebuild(activity::Rebuild::Coverage));
                return Ok(None);
            }
            Some(Err(watch::Rebuild::Namespace)) => {
                self.emit(activity::Event::Rebuild(activity::Rebuild::Namespace));
                return Ok(None);
            }
            None => {
                self.emit(activity::Event::Rebuild(activity::Rebuild::NoCurrentWatch));
                return Ok(None);
            }
        };
        let _sample = crate::performance::Sample::begin("local_incremental_scan");
        self.check_root()?;
        let mut entries = previous.clone();
        let mut changed_hashes = BTreeMap::new();
        for (path, namespace_changed) in dirty {
            self.count(|counts| counts.visited += 1);
            if !self.recheck_path(
                previous,
                &mut entries,
                &mut changed_hashes,
                &path,
                namespace_changed,
                cancel,
            )? {
                self.emit(activity::Event::Rebuild(activity::Rebuild::Namespace));
                return Ok(None);
            }
            self.count(|counts| counts.snapshot = entries.len() as u64);
        }
        self.check_root()?;
        if entries.len() > self.max_items {
            return Ok(None);
        }
        if !self
            .watcher
            .borrow()
            .as_ref()
            .is_some_and(watch::Watches::mount_coverage_current)
        {
            self.hashes.take();
            return Ok(None);
        }
        let mut hashes = self.hashes.borrow_mut();
        for (path, hash) in changed_hashes {
            if let Some(hash) = hash {
                hashes.insert(path, hash);
            } else {
                hashes.remove(&path);
            }
        }
        if let Some(watcher) = self.watcher.borrow_mut().as_mut() {
            watcher.settle(previous, &mut entries);
        }
        Ok(Some(ScanResult {
            entries,
            coverage: ObservationCoverage::Complete,
            issues: Vec::new(),
        }))
    }

    fn recheck_path(
        &self,
        previous: &BTreeMap<Path, Arc<LocalObservation>>,
        entries: &mut BTreeMap<Path, Arc<LocalObservation>>,
        changed_hashes: &mut BTreeMap<Path, Option<CachedHash>>,
        path: &StdPath,
        namespace_changed: bool,
        cancel: &CancellationToken,
    ) -> Result<bool, ScanError> {
        let parent = path.parent().unwrap();
        let Ok(directory) = self.directory(parent) else {
            return Ok(false);
        };
        let before = directory.metadata().map_err(io_error)?;
        if !parent.as_os_str().is_empty()
            && !previous
                .get(parent)
                .is_some_and(|entry| entry.identity == Evidence::Known(local_identity(&before)))
        {
            return Ok(false);
        }
        let old = previous.get(path);
        if old.is_some_and(|entry| entry.kind != Evidence::Known(FileKind::Regular)) {
            return Ok(false);
        }
        let name = path.file_name().unwrap();
        let anchored = descriptor(&directory).join(name);
        if old.is_none() {
            if let Ok(meta) = std::fs::symlink_metadata(&anchored) {
                if self.leaves_out(name, &meta)? {
                    return if namespace_changed {
                        self.recheck_parent(entries, parent, &before, &directory, cancel)
                    } else {
                        Ok(true)
                    };
                }
            }
        }
        if namespace_changed && old.is_none() {
            if let Ok(meta) = std::fs::symlink_metadata(&anchored) {
                if meta.is_dir() {
                    if meta.dev() != before.dev()
                        || !self.read_new_directory(
                            &directory,
                            parent,
                            path,
                            &meta,
                            entries,
                            changed_hashes,
                            cancel,
                        )?
                    {
                        return Ok(false);
                    }
                    return self.recheck_parent(entries, parent, &before, &directory, cancel);
                }
            }
        }
        match std::fs::symlink_metadata(&anchored) {
            Ok(meta) if meta.is_file() && meta.nlink() == 1 && meta.dev() == before.dev() => {
                match self.collect_entry(&directory, parent, path, &meta, None, cancel)? {
                    (entry, Some(hash), None)
                        if namespace_changed
                            || old.is_some_and(|old| old.identity == entry.identity) =>
                    {
                        changed_hashes.insert(path.to_path_buf(), Some(hash));
                        entries.insert(path.to_path_buf(), Arc::new(entry));
                    }
                    _ => return Ok(false),
                }
            }
            Err(error) if namespace_changed && error.kind() == std::io::ErrorKind::NotFound => {
                if old.is_some() {
                    self.vanished.set(true);
                }
                changed_hashes.insert(path.to_path_buf(), None);
                entries.remove(path);
            }
            // Writes to an anonymous O_TMPFILE, such as an operation's scratch file, are
            // reported under a `#<inode>` name that never exists. Absent before and now,
            // the path changes nothing; rebuilding here reread the whole tree after
            // every operation.
            Err(error) if old.is_none() && error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Ok(false),
        }
        if namespace_changed {
            return self.recheck_parent(entries, parent, &before, &directory, cancel);
        }
        let after = directory.metadata().map_err(io_error)?;
        Ok(stamp(&before) == stamp(&after))
    }

    /// Refreshes the changed directory's own entry, then confirms it stayed stable.
    fn recheck_parent(
        &self,
        entries: &mut BTreeMap<Path, Arc<LocalObservation>>,
        parent: &StdPath,
        before: &std::fs::Metadata,
        directory: &File,
        cancel: &CancellationToken,
    ) -> Result<bool, ScanError> {
        if let Some(grandparent) = parent.parent() {
            let Ok(grandparent_fd) = self.directory(grandparent) else {
                return Ok(false);
            };
            let (entry, _, _) =
                self.collect_entry(&grandparent_fd, grandparent, parent, before, None, cancel)?;
            entries.insert(parent.to_path_buf(), Arc::new(entry));
        }
        let after = directory.metadata().map_err(io_error)?;
        Ok(stamp(before) == stamp(&after))
    }

    /// Reads a directory created since the last scan, and everything already in it,
    /// adding it to the watch set first. False when a full rescan is needed instead.
    #[allow(clippy::too_many_arguments)]
    fn read_new_directory(
        &self,
        directory: &File,
        parent: &StdPath,
        path: &StdPath,
        meta: &std::fs::Metadata,
        entries: &mut BTreeMap<Path, Arc<LocalObservation>>,
        changed_hashes: &mut BTreeMap<Path, Option<CachedHash>>,
        cancel: &CancellationToken,
    ) -> Result<bool, ScanError> {
        let depth = path.components().count();
        if depth > MAX_DEPTH {
            return Ok(false);
        }
        let (entry, _, problem) =
            self.collect_entry(directory, parent, path, meta, None, cancel)?;
        if problem.is_some() {
            return Ok(false);
        }
        let expected = self.check_root()?;
        let mut watcher = self.watcher.borrow_mut().take();
        if watcher.is_none() {
            return Ok(false);
        }
        let mut result = ScanResult {
            entries: BTreeMap::from([(path.to_path_buf(), Arc::new(entry))]),
            coverage: ObservationCoverage::Complete,
            issues: Vec::new(),
        };
        let mut hashes = BTreeMap::new();
        let walked = self.walk(
            vec![(path.to_path_buf(), depth, (meta.dev(), meta.ino()))],
            &expected,
            &BTreeMap::new(),
            &mut watcher,
            &mut result,
            &mut hashes,
            cancel,
        );
        let complete = watcher.is_some()
            && result.coverage == ObservationCoverage::Complete
            && entries.len() + result.entries.len() <= self.max_items;
        self.watcher.replace(watcher);
        walked?;
        if !complete {
            return Ok(false);
        }
        for (path, hash) in hashes {
            changed_hashes.insert(path, Some(hash));
        }
        entries.extend(result.entries);
        Ok(true)
    }

    /// Reads native paths and SHA-256 in bounded buffers, checking cancellation and stability.
    pub(crate) fn scan(&self, cancel: &CancellationToken) -> Result<ScanResult, ScanError> {
        let _sample = crate::performance::Sample::begin("local_full_scan");
        let previous = self.hashes.take();
        let mut hashes = BTreeMap::new();
        if cancel.is_cancelled() {
            return Err(ScanError::Cancelled);
        }
        self.retire_watcher();
        let expected = self.check_root()?;
        let mut watcher = (cacheable(&self.root) || self.mirror.is_some())
            .then(watch::Watches::open)
            .flatten();
        let mut result = ScanResult {
            entries: BTreeMap::new(),
            coverage: ObservationCoverage::Complete,
            issues: Vec::new(),
        };
        self.walk(
            vec![(PathBuf::new(), 0, (expected.dev(), expected.ino()))],
            &expected,
            &previous,
            &mut watcher,
            &mut result,
            &mut hashes,
            cancel,
        )?;
        self.check_root()?;
        if result.coverage != ObservationCoverage::Complete {
            for entry in result.entries.values_mut() {
                Arc::make_mut(entry).coverage = result.coverage;
            }
        } else {
            self.hashes.replace(hashes);
            self.watcher.replace(watcher);
        }
        Ok(result)
    }

    /// Reads every directory below the given ones, watching each before listing it so
    /// a change made during the read is still notified.
    #[allow(clippy::too_many_arguments)]
    fn walk(
        &self,
        mut pending: Vec<(PathBuf, usize, (u64, u64))>,
        expected: &std::fs::Metadata,
        previous: &BTreeMap<Path, CachedHash>,
        watcher: &mut Option<watch::Watches>,
        result: &mut ScanResult,
        hashes: &mut BTreeMap<Path, CachedHash>,
        cancel: &CancellationToken,
    ) -> Result<(), ScanError> {
        while let Some((parent, depth, identity)) = pending.pop() {
            self.report(&parent);
            let directory = match self.directory(&parent) {
                Ok(directory) => directory,
                Err(_) => {
                    issue(result, ScanIssueKind::Unreadable);
                    continue;
                }
            };
            let actual = directory.metadata().map_err(io_error)?;
            if (actual.dev(), actual.ino()) != identity {
                issue(result, ScanIssueKind::Unstable);
                continue;
            }
            if actual.dev() != expected.dev()
                || watcher.as_mut().is_some_and(|watcher| {
                    let mut watch = || match &self.mirror {
                        // Notifications for a portal tree come from its native directory.
                        Some(mirror) => mirror_directory(mirror, &parent)
                            .is_none_or(|native| watcher.add(&native, &parent).is_none()),
                        None => watcher.add(&directory, &parent).is_none(),
                    };
                    // The number of watches is limited, and the former ones only help.
                    watch() && (self.former_watcher.take().is_none() || watch())
                })
            {
                *watcher = None;
            }
            if cancel.is_cancelled() {
                return Err(ScanError::Cancelled);
            }
            let before = directory.metadata().map_err(io_error)?;
            // The entry was read before the watch existed, and a change made in between is
            // never notified. Left as it was, it would contradict the disk indefinitely.
            if let Some(entry) = result.entries.get_mut(&parent) {
                let entry = Arc::make_mut(entry);
                entry.modified_at = modified_at(&before);
                entry.changed_at = changed_at(&before);
            }
            let listing = match std::fs::read_dir(descriptor(&directory)) {
                Ok(listing) => listing,
                Err(_) => {
                    issue(result, ScanIssueKind::Unreadable);
                    continue;
                }
            };
            for entry in listing {
                self.count(|counts| counts.visited += 1);
                if cancel.is_cancelled() {
                    return Err(ScanError::Cancelled);
                }
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(_) => {
                        issue(result, ScanIssueKind::Unreadable);
                        continue;
                    }
                };
                let name = entry.file_name();
                if (parent.as_os_str().is_empty() && name == ".drivesync") || ignored(&name) {
                    continue;
                }
                let path = parent.join(&name);
                if result.entries.len() >= self.max_items {
                    issue(result, ScanIssueKind::LimitReached);
                    pending.clear();
                    break;
                }
                let anchored = descriptor(&directory).join(&name);
                let meta = match std::fs::symlink_metadata(&anchored) {
                    Ok(meta) => meta,
                    Err(_) => {
                        issue(result, ScanIssueKind::Unreadable);
                        continue;
                    }
                };
                if self.leaves_out(&name, &meta)? {
                    continue;
                }
                let (entry, verified, problem) = self.collect_entry(
                    &directory,
                    &parent,
                    &path,
                    &meta,
                    previous.get(&path),
                    cancel,
                )?;
                let is_directory = entry.kind == Evidence::Known(FileKind::Directory);
                if meta.is_file() && (meta.nlink() != 1 || meta.dev() != expected.dev()) {
                    *watcher = None;
                }
                if let Some(verified) = verified {
                    hashes.insert(path.clone(), verified);
                }
                if let Some(problem) = problem {
                    issue(result, problem);
                }
                result.entries.insert(path.clone(), Arc::new(entry));
                self.count(|counts| counts.snapshot = result.entries.len() as u64);
                if is_directory {
                    if depth >= MAX_DEPTH {
                        issue(result, ScanIssueKind::LimitReached);
                    } else {
                        // Queue names and observed identities, not open directory descriptors.
                        // Wide trees therefore cannot exhaust the process descriptor limit.
                        pending.push((path, depth + 1, (meta.dev(), meta.ino())));
                    }
                }
            }
            self.count(|counts| counts.directories += 1);
            let after = directory.metadata().map_err(io_error)?;
            if stamp(&before) != stamp(&after) {
                issue(result, ScanIssueKind::Unstable);
            }
        }
        Ok(())
    }

    fn collect_entry(
        &self,
        directory: &File,
        parent: &StdPath,
        path: &StdPath,
        meta: &std::fs::Metadata,
        previous: Option<&CachedHash>,
        cancel: &CancellationToken,
    ) -> Result<(LocalObservation, Option<CachedHash>, Option<ScanIssueKind>), ScanError> {
        self.count(|counts| counts.selected += 1);
        self.report(path);
        let name = path.file_name().ok_or(ScanError::Unavailable)?;
        let anchored = descriptor(directory).join(name);
        let kind = if meta.is_file() {
            FileKind::Regular
        } else if meta.is_dir() {
            FileKind::Directory
        } else if meta.file_type().is_symlink() {
            FileKind::Symlink
        } else {
            FileKind::Unsupported
        };
        let mut verified_hash = None;
        let mut problem = None;
        let mut checksum = Evidence::NotApplicable;
        let mut can_read = Evidence::NotApplicable;
        let mut representation = Evidence::NotApplicable;
        if kind == FileKind::Regular {
            match hash(
                self.strategy,
                &anchored,
                meta,
                previous,
                cancel,
                |event| match event {
                    HashProgress::Reused => self.count(|counts| counts.hashes_reused += 1),
                    HashProgress::Start(total) => {
                        self.emit(activity::Event::ChecksumStart { path, total })
                    }
                    HashProgress::Bytes(bytes) => self.emit(activity::Event::ChecksumBytes(bytes)),
                    HashProgress::End(result) => self.emit(activity::Event::ChecksumEnd(result)),
                },
            ) {
                Ok(verified) => {
                    checksum = Evidence::Known(verified.digest.clone());
                    representation = Evidence::Known(verified.representation.clone());
                    verified_hash = Some(verified);
                    can_read = Evidence::Known(true);
                }
                Err(ScanError::Cancelled) => return Err(ScanError::Cancelled),
                Err(ScanError::PermissionDenied) => {
                    checksum = Evidence::PermissionDenied;
                    can_read = Evidence::Known(false);
                    problem = Some(ScanIssueKind::Unreadable);
                }
                Err(_) => {
                    checksum = Evidence::Unavailable;
                    can_read = Evidence::Unavailable;
                    problem = Some(ScanIssueKind::Unstable);
                }
            }
        }
        let observed_at = now();
        self.count(|counts| counts.completed += 1);
        Ok((
            LocalObservation {
                representation,
                sync_root_id: self.sync_root_id.clone(),
                state: FileState::Present,
                path: Some(path.to_path_buf()),
                name: name
                    .to_str()
                    .map(|name| Evidence::Known(name.to_owned()))
                    .unwrap_or(Evidence::Unsupported),
                parent: Evidence::Known(parent.to_path_buf()),
                kind: Evidence::Known(kind),
                identity: Evidence::Known(local_identity(meta)),
                size: if kind == FileKind::Regular {
                    Evidence::Known(meta.len())
                } else {
                    Evidence::NotApplicable
                },
                modified_at: modified_at(meta),
                changed_at: changed_at(meta),
                checksum,
                capabilities: Evidence::Known(LocalCapabilities {
                    can_read,
                    can_write: access(&anchored, libc::W_OK),
                    // Check the directory reached by our pinned descriptor, not the procfs symlink.
                    can_rename: access(&descriptor(directory).join("."), libc::W_OK | libc::X_OK),
                    can_delete: Evidence::NotCollected,
                }),
                observed_at,
                coverage: ObservationCoverage::Complete,
                origins: None,
            },
            verified_hash,
            problem,
        ))
    }
}
pub(crate) fn now() -> DateTime {
    crate::orchestrator::timestamp()
}
pub(crate) fn ignored(name: &std::ffi::OsStr) -> bool {
    name.as_bytes().starts_with(b".drivesync-transfer-")
        || crate::projections::private_trash_name(name)
        || crate::projections::libreoffice_lock_name(name)
}
fn issue(result: &mut ScanResult, kind: ScanIssueKind) {
    result.coverage = ObservationCoverage::Partial;
    if result.issues.len() < 256 {
        result.issues.push(ScanIssue { kind });
    }
}
fn local_identity(meta: &std::fs::Metadata) -> LocalIdentity {
    LocalIdentity {
        device_id: meta.dev(),
        inode: meta.ino(),
        mount_id: None,
        birth_ns: crate::models::birth_ns(meta),
    }
}
fn modified_at(meta: &std::fs::Metadata) -> Evidence<DateTime> {
    Evidence::Known(DateTime {
        unix_millis: meta.mtime() * 1000 + meta.mtime_nsec() / 1_000_000,
    })
}
fn changed_at(meta: &std::fs::Metadata) -> Evidence<DateTime> {
    Evidence::Known(DateTime {
        unix_millis: meta.ctime() * 1000 + meta.ctime_nsec() / 1_000_000,
    })
}
fn stamp(meta: &std::fs::Metadata) -> FileStamp {
    (
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
    )
}
enum HashProgress {
    Reused,
    Start(u64),
    Bytes(u64),
    End(Result<(), ScanError>),
}

fn hash(
    strategy: ContentStrategy,
    path: &StdPath,
    expected: &std::fs::Metadata,
    previous: Option<&CachedHash>,
    cancel: &CancellationToken,
    progress: impl Fn(HashProgress),
) -> Result<CachedHash, ScanError> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(io_error)?;
    let before = file.metadata().map_err(io_error)?;
    if !before.is_file() || stamp(expected) != stamp(&before) {
        return Err(ScanError::Unavailable);
    }
    let fingerprint = stamp(&before);
    let birth_ns = crate::models::birth_ns(&before);
    let verified = match previous.filter(|cache| {
        cache.stamp == fingerprint
            && cache.birth_ns == birth_ns
            && cache.checked.elapsed() < HASH_AUDIT_INTERVAL
            && digest_cacheable(&file)
    }) {
        Some(cached) => {
            let _sample = crate::performance::Sample::begin("local_sha256_reuse");
            progress(HashProgress::Reused);
            cached.clone()
        }
        None => CachedHash {
            stamp: fingerprint,
            birth_ns,
            digest: if before.len() >= crate::activity::HASH_PROGRESS_MIN {
                let total = before.len();
                progress(HashProgress::Start(total));
                let result = digest(strategy, &mut file, cancel, |bytes| {
                    progress(HashProgress::Bytes(bytes))
                });
                progress(HashProgress::End(
                    result.as_ref().map(|_| ()).map_err(|error| *error),
                ));
                result?
            } else {
                digest(strategy, &mut file, cancel, |_| {})?
            },
            representation: {
                use std::io::{Seek, SeekFrom};
                file.seek(SeekFrom::Start(0)).map_err(io_error)?;
                crate::placeholder::inspect(&mut file).map_err(io_error)?
            },
            checked: Instant::now(),
        },
    };
    if cancel.is_cancelled() {
        return Err(ScanError::Cancelled);
    }
    let after = file.metadata().map_err(io_error)?;
    let named = std::fs::symlink_metadata(path).map_err(io_error)?;
    if fingerprint != stamp(&after)
        || fingerprint != stamp(&named)
        || birth_ns != crate::models::birth_ns(&after)
        || birth_ns != crate::models::birth_ns(&named)
    {
        return Err(ScanError::Unavailable);
    }
    Ok(verified)
}

const HOST_PATH: &[u8] = b"user.document-portal.host-path\0";

/// The native directory behind a document-portal root, opened only when it is reachable
/// from the sandbox, lies on a local filesystem that delivers inotify events, and holds
/// the same private root marker as the admitted root. The host path comes from the
/// portal itself; the marker's random token proves it is still the admitted directory.
fn native_mirror(root: &File, sync_root_id: &SyncRootId) -> Option<File> {
    if !document_portal(root) {
        return None;
    }
    let mut value = vec![0u8; 4096];
    let length = unsafe {
        libc::fgetxattr(
            root.as_raw_fd(),
            HOST_PATH.as_ptr().cast(),
            value.as_mut_ptr().cast(),
            value.len(),
        )
    };
    let length = usize::try_from(length).ok()?;
    value.truncate(length);
    while value.last() == Some(&0) {
        value.pop();
    }
    if value.is_empty() || value.contains(&0) {
        return None;
    }
    verified_mirror(
        root,
        &PathBuf::from(std::ffi::OsString::from_vec(value)),
        sync_root_id,
    )
}

/// Opens `host` as the native mirror of `root` when it is a local filesystem directory
/// that holds the same root marker.
fn verified_mirror(root: &File, host: &StdPath, sync_root_id: &SyncRootId) -> Option<File> {
    // Resolves symlinked prefixes such as /home -> /var/home before the no-follow walk.
    let mirror = self::root(&std::fs::canonicalize(host).ok()?).ok()?;
    if !cacheable(&mirror) || document_portal(&mirror) {
        return None;
    }
    let marker = |directory: &File| -> Option<Vec<u8>> {
        let metadata = open_directory(&descriptor(directory).join(".drivesync")).ok()?;
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(descriptor(&metadata).join(format!("root-{}.json", sync_root_id.0)))
            .ok()?;
        let mut bytes = Vec::new();
        (&mut file).take(4097).read_to_end(&mut bytes).ok()?;
        (!bytes.is_empty() && bytes.len() <= 4096).then_some(bytes)
    };
    let expected = marker(root)?;
    (marker(&mirror)? == expected).then_some(mirror)
}

/// Opens a directory below the native mirror without following symlinks.
fn mirror_directory(mirror: &File, path: &StdPath) -> Option<File> {
    let mut current = mirror.try_clone().ok()?;
    for part in path.components() {
        let Component::Normal(name) = part else {
            return None;
        };
        current = open_directory(&descriptor(&current).join(name)).ok()?;
    }
    Some(current)
}

/// Whether a digest may be reused while the file's stamp is unchanged. Besides local
/// filesystems this includes the Flatpak document portal, which reports the stamps of
/// the files it exposes. Native notifications still exclude it: changes made outside
/// the portal are not notified through it, so such trees are polled instead.
fn digest_cacheable(file: &File) -> bool {
    cacheable(file) || document_portal(file)
}

fn document_portal(file: &File) -> bool {
    const FUSE_SUPER_MAGIC: libc::__fsword_t = 0x6573_5546;
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    if unsafe { libc::fstatfs(file.as_raw_fd(), stat.as_mut_ptr()) } != 0
        || unsafe { stat.assume_init() }.f_type != FUSE_SUPER_MAGIC
    {
        return false;
    }
    std::fs::read_link(descriptor(file)).is_ok_and(|path| path.starts_with("/run/flatpak/doc/"))
}

fn cacheable(file: &File) -> bool {
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // FUSE and network mounts may cache or synthesize their inode timestamps.
    if unsafe { libc::fstatfs(file.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return false;
    }
    matches!(
        unsafe { stat.assume_init() }.f_type,
        libc::EXT4_SUPER_MAGIC
            | libc::BTRFS_SUPER_MAGIC
            | libc::XFS_SUPER_MAGIC
            | libc::TMPFS_MAGIC
    )
}

fn digest(
    strategy: ContentStrategy,
    file: &mut File,
    cancel: &CancellationToken,
    progress: impl Fn(u64),
) -> Result<Checksum, ScanError> {
    let _sample = crate::performance::Sample::begin("local_sha256");
    let mut hash = strategy.start();
    let mut buffer = [0; 65536];
    let mut bytes = 0;
    loop {
        if cancel.is_cancelled() {
            return Err(ScanError::Cancelled);
        }
        let count = file.read(&mut buffer).map_err(io_error)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
        bytes += count as u64;
        progress(bytes);
    }
    Ok(hash.finish())
}

fn access(path: &StdPath, mode: i32) -> Evidence<bool> {
    use std::ffi::CString;
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return Evidence::Unavailable;
    };
    if unsafe {
        libc::faccessat(
            libc::AT_FDCWD,
            path.as_ptr(),
            mode,
            libc::AT_EACCESS | libc::AT_SYMLINK_NOFOLLOW,
        )
    } == 0
    {
        return Evidence::Known(true);
    }
    match std::io::Error::last_os_error().raw_os_error() {
        Some(libc::EACCES | libc::EPERM | libc::EROFS) => Evidence::Known(false),
        _ => Evidence::Unavailable,
    }
}

#[cfg(test)]
pub(crate) mod tests;
