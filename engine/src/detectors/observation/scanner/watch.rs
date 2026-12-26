//! Inotify batches are invalidation hints. Only freshly read filesystem facts become observations.
use super::{descriptor, ignored, Evidence, File, FileKind, LocalObservation, Path, StdPath};
use std::{
    collections::BTreeMap,
    ffi::{CString, OsStr},
    io::{ErrorKind, Read},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::ffi::OsStrExt,
    },
    sync::Arc,
    time::Instant,
};

const DATA_EVENTS: u32 = libc::IN_ATTRIB | libc::IN_MODIFY | libc::IN_CLOSE_WRITE;
const ENTRY_EVENTS: u32 =
    libc::IN_CREATE | libc::IN_DELETE | libc::IN_MOVED_FROM | libc::IN_MOVED_TO;
const TREE_EVENTS: u32 = libc::IN_DELETE_SELF | libc::IN_MOVE_SELF;
const ENTRY_FLAGS: u32 = DATA_EVENTS | ENTRY_EVENTS;

pub(super) enum Rebuild {
    Namespace,
    Coverage,
}

pub(super) struct Watches {
    fd: File,
    directories: BTreeMap<i32, Path>,
    pub(super) started: Instant,
    mounts: Vec<u8>,
    trails: Trails,
    /// The rename whose second half was not read yet.
    leaving: Option<(u32, Path)>,
}

/// Paths each renamed file came from since the last scan, oldest first. None are left at a path
/// that a file was renamed or deleted from.
#[derive(Default)]
pub(super) struct Trails(BTreeMap<Path, Vec<Path>>);

impl Trails {
    const LONGEST: usize = 8;

    fn of(&self, entries: &Entries, path: &StdPath) -> Vec<Path> {
        self.0.get(path).cloned().unwrap_or_else(|| {
            let origins = entries.get(path).and_then(|entry| entry.origins.as_deref());
            origins.unwrap_or_default().to_vec()
        })
    }

    /// A file that takes a path keeps what its former file left there, since saving replaces it.
    fn renamed(&mut self, entries: &Entries, from: Path, to: Path) {
        let mut trail = self.of(entries, &to);
        trail.extend(self.of(entries, &from));
        self.0.insert(from.clone(), Vec::new());
        // The engine puts downloads in place by renaming them from names of its own.
        if !from.file_name().is_some_and(ignored) {
            trail.push(from);
        }
        trail.dedup();
        trail.drain(..trail.len().saturating_sub(Self::LONGEST));
        self.0.insert(to, trail);
    }

    /// Hands the trails over to the files that were read since.
    fn settle(&self, previous: &Entries, entries: &mut Entries) {
        let kept: Vec<_> = previous
            .iter()
            .filter(|(path, old)| old.origins.is_some() && !self.0.contains_key(*path))
            .map(|(path, old)| (path.clone(), old.origins.clone()))
            .collect();
        let new = self.0.iter().map(|(path, trail)| {
            let origins = (!trail.is_empty()).then(|| trail.as_slice().into());
            (path.clone(), origins)
        });
        for (path, origins) in kept.into_iter().chain(new) {
            if let Some(entry) = entries.get_mut(&path) {
                if entry.origins != origins && entry.kind == Evidence::Known(FileKind::Regular) {
                    Arc::make_mut(entry).origins = origins;
                }
            }
        }
    }
}
type Entries = BTreeMap<Path, Arc<LocalObservation>>;

impl Watches {
    pub(super) fn open() -> Option<Self> {
        let mounts = std::fs::read("/proc/self/mountinfo").ok()?;
        let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
        if fd < 0 {
            return None;
        }
        Some(Self {
            fd: unsafe { File::from_raw_fd(fd) },
            directories: BTreeMap::new(),
            started: Instant::now(),
            mounts,
            trails: Trails::default(),
            leaving: None,
        })
    }

    pub(super) fn add(&mut self, directory: &File, relative: &StdPath) -> Option<()> {
        let path = CString::new(descriptor(directory).as_os_str().as_bytes()).ok()?;
        let watch = unsafe {
            libc::inotify_add_watch(
                self.fd.as_raw_fd(),
                path.as_ptr(),
                ENTRY_FLAGS | TREE_EVENTS | libc::IN_ONLYDIR,
            )
        };
        if watch < 0
            || self
                .directories
                .insert(watch, relative.to_path_buf())
                .is_some()
        {
            return None;
        }
        Some(())
    }

    pub(super) fn handle(&self) -> Option<File> {
        self.fd.try_clone().ok()
    }

    pub(super) fn mount_coverage_current(&self) -> bool {
        std::fs::read("/proc/self/mountinfo").is_ok_and(|mounts| mounts == self.mounts)
    }

    /// Tells the files of an incremental scan where they came from. A file that is already gone
    /// from where it was renamed to is followed further by the events still queued.
    pub(super) fn settle(&mut self, previous: &Entries, entries: &mut Entries) {
        self.trails.settle(previous, entries);
        let gone =
            |path: &Path, trail: &Vec<Path>| !trail.is_empty() && !entries.contains_key(path);
        self.trails.0.retain(|path, trail| gone(path, trail));
    }

    /// Tells the files of a whole scan where they came from, by what this former watch still saw
    /// while the scan ran. The new watch may have seen the same renames and will repeat them, so
    /// it starts from their outcome. A folder that moved is still known by its former path here,
    /// where nothing is found for them.
    pub(super) fn hand_over(
        mut self,
        previous: &Entries,
        entries: &mut Entries,
        next: Option<&mut Self>,
    ) {
        let mut buffer = [0u8; 16 * 1024];
        for _ in 0..128 {
            match self.fd.read(&mut buffer) {
                Ok(n) if n > 0 => self.follow(&buffer[..n], previous),
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                _ => break,
            }
        }
        self.trails.settle(previous, entries);
        if let Some(next) = next {
            next.trails = self.trails;
        }
    }

    fn follow(&mut self, data: &[u8], entries: &Entries) {
        let mut rest = data;
        while let Some((event, name, next)) = next_event(rest) {
            rest = next;
            if event.mask & libc::IN_Q_OVERFLOW != 0 {
                // Whatever was lost may have renamed any of them again.
                self.trails = Trails::default();
                self.leaving = None;
            }
            let Some(directory) = self.directories.get(&event.wd) else {
                continue;
            };
            if name.is_empty() || event.mask & libc::IN_ISDIR != 0 {
                continue;
            }
            let path = directory.join(name);
            if event.mask & libc::IN_MOVED_TO != 0 {
                // Without its first half the file came from outside, or from a folder that was
                // not watched yet. The former watch then told where from.
                if let Some((_, from)) = self.leaving.take_if(|(cookie, _)| *cookie == event.cookie)
                {
                    self.trails.renamed(entries, from, path);
                }
            } else if event.mask & libc::IN_MOVED_FROM != 0 {
                if let Some((_, gone)) = self.leaving.replace((event.cookie, path)) {
                    self.trails.0.insert(gone, Vec::new());
                }
            } else if event.mask & libc::IN_DELETE != 0 {
                self.trails.0.insert(path, Vec::new());
            }
        }
    }

    /// A live stream can never infer absence.
    pub(super) fn dirty(
        &mut self,
        entries: &Entries,
        limit: usize,
    ) -> Result<BTreeMap<Path, bool>, Rebuild> {
        // A mount can hide a watched path without producing a directory event.
        if !self.mount_coverage_current() {
            return Err(Rebuild::Coverage);
        }
        let mut dirty = BTreeMap::new();
        let mut buffer = [0u8; 16 * 1024];
        for _ in 0..128 {
            match self.fd.read(&mut buffer) {
                Ok(0) => return Err(Rebuild::Coverage),
                Ok(n) => {
                    self.follow(&buffer[..n], entries);
                    self.collect(&buffer[..n], &mut dirty, limit)?;
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(dirty),
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return Err(Rebuild::Coverage),
            }
        }
        Err(Rebuild::Coverage)
    }

    fn collect(
        &self,
        data: &[u8],
        dirty: &mut BTreeMap<Path, bool>,
        limit: usize,
    ) -> Result<(), Rebuild> {
        let mut rest = data;
        while !rest.is_empty() {
            let (event, name, next) = next_event(rest).ok_or(Rebuild::Coverage)?;
            rest = next;
            if event.mask & (libc::IN_Q_OVERFLOW | libc::IN_UNMOUNT | libc::IN_IGNORED) != 0 {
                return Err(Rebuild::Coverage);
            }
            let directory = self.directories.get(&event.wd).ok_or(Rebuild::Coverage)?;
            if name.is_empty() {
                return Err(Rebuild::Namespace);
            }
            if ignored(name) || (directory.as_os_str().is_empty() && name == ".drivesync") {
                continue;
            }
            // A directory entry event carries IN_ISDIR; the scanner reads a new directory
            // itself and rebuilds for any other directory change.
            if event.mask & !(ENTRY_FLAGS | libc::IN_ISDIR) != 0 {
                return Err(Rebuild::Namespace);
            }
            let path = directory.join(name);
            if dirty.len() >= limit && !dirty.contains_key(&path) {
                return Err(Rebuild::Coverage);
            }
            *dirty.entry(path).or_default() |= event.mask & ENTRY_EVENTS != 0;
        }
        Ok(())
    }
}

/// The first event of a batch, the name it carries and the rest of the batch.
fn next_event(data: &[u8]) -> Option<(libc::inotify_event, &OsStr, &[u8])> {
    let header = std::mem::size_of::<libc::inotify_event>();
    let bytes = data.get(..header)?;
    // inotify writes native headers with variable-length names.
    let event = unsafe {
        bytes
            .as_ptr()
            .cast::<libc::inotify_event>()
            .read_unaligned()
    };
    let end = header.checked_add(event.len as usize)?;
    let name = data.get(header..end)?.split(|b| *b == 0).next();
    Some((
        event,
        OsStr::from_bytes(name.unwrap_or_default()),
        data.get(end..)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_overflow_invalidates_all_pending_event_evidence() {
        let watches = Watches::open().unwrap();
        let header: Vec<_> = [
            (-1_i32).to_ne_bytes(),
            libc::IN_Q_OVERFLOW.to_ne_bytes(),
            0_u32.to_ne_bytes(),
            0_u32.to_ne_bytes(),
        ]
        .into_iter()
        .flatten()
        .collect();
        assert!(matches!(
            watches.collect(&header, &mut BTreeMap::new(), 100),
            Err(Rebuild::Coverage)
        ));
    }

    #[test]
    fn a_renamed_file_tells_every_path_it_had() {
        let (entries, mut trails) = (Entries::new(), Trails::default());
        let path = |path: &str| Path::from(path);
        trails.renamed(&entries, path("d/.tmp"), path("d/doc"));
        trails.renamed(&entries, path("d/doc"), path("t/doc"));
        assert_eq!(trails.0[&path("t/doc")], [path("d/.tmp"), path("d/doc")]);
        assert!(trails.0[&path("d/doc")].is_empty());
        // Saving over it again keeps where the former file came from.
        trails.renamed(&entries, path("t/.tmp"), path("t/doc"));
        assert_eq!(
            trails.0[&path("t/doc")],
            [path("d/.tmp"), path("d/doc"), path("t/.tmp")]
        );
        trails.renamed(&entries, path(".drivesync-transfer-1"), path("new"));
        assert!(trails.0[&path("new")].is_empty());
    }
}
