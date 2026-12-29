//! Linux descriptor-anchored operations. No symlink traversal or destination replacement.
pub(super) mod conflicts;
pub(super) mod downloads;
mod staging;
mod trash;
use super::activity::{
    self, Bytes, Effect, HashProgress, Outcome, Phase, Progress, Span, State, Wait,
};
use super::models::*;
use crate::{inventory::models::LocalState, models::*, providers::ContentStrategy};
use sha2::{Digest, Sha256};
use std::{
    ffi::CString,
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        },
    },
    path::{Component, Path as StdPath, PathBuf},
    sync::Arc,
};

pub(super) struct Filesystem {
    root: File,
    absolute: PathBuf,
    /// How file content is hashed, so that it compares with the provider's digests.
    digest: ContentStrategy,
    /// The records of the synchronized root, which tell a file that replaced another item from
    /// one that only moved.
    records: Option<(Arc<crate::inventory::Inventory>, crate::AccountId)>,
    /// The hidden folders that the session does not synchronize.
    hidden: Option<Arc<crate::hidden::HiddenFolders>>,
}
pub(super) struct Entry {
    pub parent: File,
    pub name: CString,
}
impl Entry {
    pub fn anchored(&self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.parent.as_raw_fd()))
            .join(std::ffi::OsStr::from_bytes(self.name.as_bytes()))
    }
}
pub(super) fn error(cause: std::io::Error) -> OperatorError {
    io_error("filesystem I/O", cause)
}
fn io_error(operation: &str, cause: std::io::Error) -> OperatorError {
    // What was observed is no longer there: the file moved or left meanwhile.
    let kind = if cause.kind() == std::io::ErrorKind::NotFound {
        OperatorErrorKind::PreconditionFailed
    } else {
        OperatorErrorKind::Unavailable
    };
    let mut failure = OperatorError::new(kind);
    failure.detail = Some(format!("{operation}: {cause}"));
    failure
}
pub(super) fn invalid() -> OperatorError {
    OperatorError::new(OperatorErrorKind::InvalidRequest)
}
pub(super) fn stale() -> OperatorError {
    OperatorError::new(OperatorErrorKind::PreconditionFailed)
}
fn directory(path: &StdPath) -> Result<File, OperatorError> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(error)
}
impl Filesystem {
    /// Pins `root`, hashing content with SHA-256 unless [`Self::hashing`] selects another digest.
    pub fn open(root: &StdPath) -> Result<Self, OperatorError> {
        if !root.is_absolute() {
            return Err(invalid());
        }
        let mut dir = directory(StdPath::new("/"))?;
        for part in root.components().skip(1) {
            let Component::Normal(name) = part else {
                return Err(invalid());
            };
            dir =
                directory(&PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd())).join(name))?;
        }
        Ok(Self {
            root: dir,
            absolute: root.to_owned(),
            digest: ContentStrategy::Sha256,
            records: None,
            hidden: None,
        })
    }
    /// Consults the records of `account` where an identity alone cannot tell two items apart.
    pub fn recorded_by(
        self,
        inventory: Arc<crate::inventory::Inventory>,
        account: crate::AccountId,
    ) -> Self {
        Self {
            records: Some((inventory, account)),
            ..self
        }
    }
    /// Takes the folders that `hidden` leaves out for part of the folder that contains them.
    pub fn leaving_out(self, hidden: Option<Arc<crate::hidden::HiddenFolders>>) -> Self {
        Self { hidden, ..self }
    }
    /// Whether the session leaves hidden folders out.
    pub fn leaves_out_hidden(&self) -> bool {
        self.hidden.is_some()
    }
    /// Hashes file content like the provider of the synchronized root.
    pub fn hashing(self, digest: ContentStrategy) -> Self {
        Self { digest, ..self }
    }
    pub fn validate_root(&self) -> Result<(), OperatorError> {
        let current = Self::open(&self.absolute)?;
        let original = self.root.metadata().map_err(error)?;
        let current = current.root.metadata().map_err(error)?;
        if original.dev() != current.dev() || original.ino() != current.ino() {
            return Err(stale());
        }
        Ok(())
    }
    pub fn entry(&self, path: &StdPath) -> Result<Entry, OperatorError> {
        let parts: Vec<_> = path.components().collect();
        if parts.is_empty()
            || parts.iter().any(|c| {
                !matches!(c, Component::Normal(_))
                    || crate::projections::private_trash_name(c.as_os_str())
                    || crate::projections::libreoffice_lock_name(c.as_os_str())
            })
            || parts.first().is_some_and(|c| c.as_os_str() == ".drivesync")
        {
            return Err(invalid());
        }
        let mut parent = self.root.try_clone().map_err(error)?;
        for part in &parts[..parts.len() - 1] {
            parent = directory(
                &PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd()))
                    .join(part.as_os_str()),
            )?;
        }
        Ok(Entry {
            parent,
            name: CString::new(parts.last().unwrap().as_os_str().as_bytes())
                .map_err(|_| invalid())?,
        })
    }
    /// Opens a directory below the root, following no links.
    fn entry_directory(&self, names: &[&str]) -> Result<File, OperatorError> {
        let mut parent = self.root.try_clone().map_err(error)?;
        for name in names {
            parent = directory(
                &PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd())).join(name),
            )?;
        }
        Ok(parent)
    }
    /// Opens a directory below the root that only this user can read, creating what is missing.
    fn private_directory(&self, names: &[&str]) -> Result<File, OperatorError> {
        let mut parent = self.root.try_clone().map_err(error)?;
        for name in names {
            let c = CString::new(*name).map_err(|_| invalid())?;
            if unsafe { libc::mkdirat(parent.as_raw_fd(), c.as_ptr(), 0o700) } != 0
                && std::io::Error::last_os_error().raw_os_error() != Some(libc::EEXIST)
            {
                return Err(error(std::io::Error::last_os_error()));
            }
            parent.sync_all().map_err(error)?;
            parent = directory(
                &PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd())).join(name),
            )?;
            let meta = parent.metadata().map_err(error)?;
            if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
                return Err(stale());
            }
        }
        Ok(parent)
    }
    pub fn temporary(&self) -> Result<File, OperatorError> {
        activity::measured(Phase::PrepareLocal, State::Waiting(Wait::LocalIo), || {
            let fd = unsafe {
                libc::openat(
                    self.root.as_raw_fd(),
                    c".".as_ptr(),
                    libc::O_TMPFILE | libc::O_RDWR | libc::O_CLOEXEC,
                    0o600,
                )
            };
            let opened = if fd < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(unsafe { File::from_raw_fd(fd) })
            };
            self.temporary_result(opened)
        })
    }
    fn temporary_result(&self, opened: std::io::Result<File>) -> Result<File, OperatorError> {
        match opened {
            Ok(file) => Ok(file),
            Err(cause) => match cause.raw_os_error() {
                Some(libc::EOPNOTSUPP | libc::EINVAL | libc::ENOSYS | libc::EISDIR) => {
                    self.temporary_named()
                }
                _ => Err(io_error("openat(O_TMPFILE)", cause)),
            },
        }
    }
    /// Scratch bytes are never published directly. Unlink before writing, leaving only
    /// the owned descriptor; durable publication still uses the journaled sibling stage.
    fn temporary_named(&self) -> Result<File, OperatorError> {
        let mut random = [0u8; 16];
        File::open("/dev/urandom")
            .and_then(|mut source| source.read_exact(&mut random))
            .map_err(|e| io_error("scratch random name", e))?;
        let name = CString::new(format!(
            ".drivesync-transfer-scratch-{:032x}",
            u128::from_ne_bytes(random)
        ))
        .map_err(|_| invalid())?;
        let fd = unsafe {
            libc::openat(
                self.root.as_raw_fd(),
                name.as_ptr(),
                libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_RDWR | libc::O_CLOEXEC,
                0o600,
            )
        };
        if fd < 0 {
            return Err(io_error(
                "openat(exclusive scratch)",
                std::io::Error::last_os_error(),
            ));
        }
        let file = unsafe { File::from_raw_fd(fd) };
        if unsafe { libc::unlinkat(self.root.as_raw_fd(), name.as_ptr(), 0) } != 0 {
            return Err(io_error(
                "unlinkat(scratch)",
                std::io::Error::last_os_error(),
            ));
        }
        Ok(file)
    }
    pub fn read(&self, path: &StdPath) -> Result<File, OperatorError> {
        activity::measured(Phase::ReadLocal, State::Waiting(Wait::LocalIo), || {
            let entry = self.entry(path)?;
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(entry.anchored())
                .map_err(error)?;
            if !file.metadata().map_err(error)?.is_file() {
                return Err(invalid());
            }
            Ok(file)
        })
    }
    pub fn observe(&self, path: &StdPath) -> Result<LocalState, OperatorError> {
        let entry = self.entry(path)?;
        let meta = std::fs::symlink_metadata(entry.anchored()).map_err(error)?;
        if !meta.is_file() && !meta.is_dir() {
            return Err(invalid());
        }
        let mut representation = Evidence::NotApplicable;
        let checksum = if meta.is_file() {
            let _sample = crate::performance::Sample::begin("operation_local_verification");
            let mut file = self.read(path)?;
            let before = file.metadata().map_err(error)?;
            representation =
                Evidence::Known(crate::placeholder::inspect(&mut file).map_err(error)?);
            file.rewind().map_err(error)?;
            let mut progress =
                HashProgress::new(Phase::Checksum, Some(before.len()), self.digest.into());
            let result = (|| {
                let mut digest = self.digest.start();
                let mut buf = [0; 65536];
                loop {
                    let n = file.read(&mut buf).map_err(error)?;
                    if n == 0 {
                        break;
                    }
                    digest.update(&buf[..n]);
                    progress.processed(n);
                }
                let after = file.metadata().map_err(error)?;
                if stamp(&before) != stamp(&after) || stamp(&meta) != stamp(&after) {
                    return Err(stale());
                }
                Ok(Evidence::Known(digest.finish()))
            })();
            progress.result(&result);
            result?
        } else {
            Evidence::NotApplicable
        };
        Ok(LocalState {
            representation,
            state: FileState::Present,
            path: Some(path.to_owned()),
            name: path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| Evidence::Known(n.to_owned()))
                .unwrap_or(Evidence::Unsupported),
            parent: Evidence::Known(path.parent().unwrap_or(StdPath::new("")).to_owned()),
            kind: Evidence::Known(if meta.is_file() {
                FileKind::Regular
            } else {
                FileKind::Directory
            }),
            identity: Evidence::Known(LocalIdentity {
                device_id: meta.dev(),
                inode: meta.ino(),
                mount_id: None,
                birth_ns: crate::models::birth_ns(&meta),
            }),
            size: if meta.is_file() {
                Evidence::Known(meta.len())
            } else {
                Evidence::NotApplicable
            },
            modified_at: Evidence::Known(DateTime {
                unix_millis: meta.mtime() * 1000 + meta.mtime_nsec() / 1_000_000,
            }),
            changed_at: Evidence::Known(DateTime {
                unix_millis: meta.ctime() * 1000 + meta.ctime_nsec() / 1_000_000,
            }),
            checksum,
            capabilities: Evidence::NotCollected,
        })
    }
    /// Read-only recovery may accept incidental timestamp changes when the pinned source bytes match.
    /// This never authorizes continuing a transfer or mutating from stale preconditions.
    pub(in crate::orchestrator::operations) fn reconcile_source(
        &self,
        expected: &LocalState,
    ) -> Result<LocalState, OperatorError> {
        let current = self.observe(expected.path.as_deref().ok_or_else(invalid)?)?;
        if current.identity != expected.identity
            || current.kind != Evidence::Known(FileKind::Regular)
            || current.size != expected.size
            || !matches!((&current.checksum,&expected.checksum),(Evidence::Known(a),Evidence::Known(b)) if a==b && crate::providers::supported_checksum(a) && !a.value.is_empty())
        {
            return Err(stale());
        }
        Ok(current)
    }
    /// The local side of a remote change that was found applied. The item may have been edited,
    /// moved or deleted since; that is a change after the one confirmed here, which is recorded
    /// with the evidence it was made from.
    pub(in crate::orchestrator::operations) fn sent_source(
        &self,
        action: OperationAction,
        sent: &LocalState,
    ) -> LocalState {
        self.check_remote_source(action, sent)
            .or_else(|_| self.reconcile_source(sent))
            .unwrap_or_else(|_| sent.clone())
    }
    /// Walks ancestors without following symlinks. Only ENOENT proves an absent ancestor.
    fn parent_if_present(&self, path: &StdPath) -> Result<Option<File>, OperatorError> {
        self.validate_root()?;
        let parts: Vec<_> = path.components().collect();
        if parts.is_empty()
            || parts.iter().any(|part| {
                !matches!(part, Component::Normal(_))
                    || crate::projections::private_trash_name(part.as_os_str())
                    || crate::projections::libreoffice_lock_name(part.as_os_str())
            })
            || parts
                .first()
                .is_some_and(|part| part.as_os_str() == ".drivesync")
        {
            return Err(invalid());
        }
        let mut parent = self.root.try_clone().map_err(error)?;
        for part in &parts[..parts.len() - 1] {
            let anchored = PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd()))
                .join(part.as_os_str());
            match OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(anchored)
            {
                Ok(directory) => parent = directory,
                Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(cause) => return Err(error(cause)),
            }
        }
        Ok(Some(parent))
    }
    /// An absent ancestor establishes path absence, but access or type failures never do.
    pub fn check_absent(&self, path: &StdPath) -> Result<(), OperatorError> {
        let Some(parent) = self.parent_if_present(path)? else {
            return Ok(());
        };
        let anchored = PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd()))
            .join(path.file_name().ok_or_else(invalid)?);
        match std::fs::symlink_metadata(anchored) {
            Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => Ok(()),
            _ => Err(stale()),
        }
    }
    /// An absent local source may also have an absent parent. Other effects still pin a parent.
    pub(in crate::orchestrator::operations) fn operation_parent_identity(
        &self,
        operation: &Operation,
    ) -> Result<Option<LocalIdentity>, OperatorError> {
        let Some(path) = &operation.local_path else {
            return Ok(None);
        };
        if operation.action != OperationAction::TrashRemote {
            return self.parent_identity(path).map(Some);
        }
        let Some(parent) = self.parent_if_present(path)? else {
            return Ok(None);
        };
        Self {
            root: parent,
            absolute: self.absolute.clone(),
            digest: self.digest,
            records: self.records.clone(),
            hidden: self.hidden.clone(),
        }
        .root_identity()
        .map(Some)
    }
    pub fn check(&self, expected: &LocalState) -> Result<LocalState, OperatorError> {
        activity::measured(Phase::CheckIdentity, State::Running, || {
            let path = expected.path.as_deref().ok_or_else(invalid)?;
            let current = self.observe(path)?;
            let identity_matches = match (&expected.identity, &current.identity) {
                (Evidence::Known(a), Evidence::Known(b)) => a == b,
                _ => false,
            };
            if expected.state != FileState::Present
                || !identity_matches
                || expected.kind != current.kind
                || expected.modified_at != current.modified_at
                || expected.changed_at != current.changed_at
                || expected.size != current.size
            {
                return Err(stale());
            }
            if let Evidence::Known(hash) = &expected.checksum {
                if !crate::providers::supported_checksum(hash)
                    || expected.checksum != current.checksum
                {
                    return Err(stale());
                }
            }
            Ok(current)
        })
    }
    /// Opens the file that `expected` describes, with the stamp that later reads compare. It is
    /// checked after it is open: a file saved by replacement between a check and the opening
    /// would send content that nothing here recorded.
    pub fn source(&self, expected: &LocalState) -> Result<(File, Stamp), OperatorError> {
        let file = self.read(expected.path.as_deref().ok_or_else(invalid)?)?;
        let stamp = stamp(&file.metadata().map_err(error)?);
        self.check(expected)?;
        Ok((file, stamp))
    }
    /// Directory replication binds the directory itself, not a snapshot of its children.
    /// Adding children may change timestamps while provider creation is in flight.
    pub fn check_remote_source(
        &self,
        action: OperationAction,
        expected: &LocalState,
    ) -> Result<LocalState, OperatorError> {
        if action != OperationAction::CreateRemoteDirectory {
            return self.check(expected);
        }
        let current = self.observe(expected.path.as_deref().ok_or_else(invalid)?)?;
        if expected.state != FileState::Present
            || expected.kind != Evidence::Known(FileKind::Directory)
            || current.kind != expected.kind
            || !matches!((&expected.identity, &current.identity),
                (Evidence::Known(a), Evidence::Known(b)) if a == b)
        {
            return Err(stale());
        }
        Ok(current)
    }
    pub(in crate::orchestrator::operations) fn movement_target(
        op: &Operation,
    ) -> Result<PathBuf, OperatorError> {
        let path = op.local_path.as_ref().ok_or_else(invalid)?;
        if op.action == OperationAction::RenameLocal {
            let name = op.name.as_ref().ok_or_else(invalid)?;
            let mut parts = StdPath::new(name).components();
            if !matches!(parts.next(), Some(Component::Normal(_))) || parts.next().is_some() {
                return Err(invalid());
            }
            Ok(path.with_file_name(name))
        } else if op.action == OperationAction::MoveLocal {
            let parent = op.parent.as_ref().ok_or_else(invalid)?;
            if parent.starts_with(path) {
                return Err(stale());
            }
            Ok(parent.join(path.file_name().ok_or_else(invalid)?))
        } else {
            Err(invalid())
        }
    }
    /// Whether a file with this birth time may be moved. Only a tree that tells no birth time at
    /// all, as the document portal, does without it: there the inode, the content and the marker
    /// of the operation name the file.
    fn tells_apart(&self, birth: Option<u128>) -> bool {
        birth.is_some()
            || self
                .root
                .metadata()
                .is_ok_and(|root| birth_ns(&root).is_none())
    }
    /// Recovery identifies the same incarnation and tagged effect; names or bytes alone are insufficient.
    pub(in crate::orchestrator::operations) fn moved(
        &self,
        record: &crate::inventory::models::RecoveryRecord,
    ) -> Result<Option<LocalState>, OperatorError> {
        let target = Self::movement_target(&record.command)?;
        if let Ok(current) = self.observe(record.local.path.as_deref().ok_or_else(invalid)?) {
            if current.identity == record.local.identity
                && current.kind == record.local.kind
                && current.checksum == record.local.checksum
            {
                return Ok(None);
            }
            return Err(stale());
        }
        self.check_absent(record.local.path.as_deref().ok_or_else(invalid)?)?;
        let current = self.observe(&target)?;
        if current.identity != record.local.identity
            || current.kind != record.local.kind
            || current.checksum != record.local.checksum
            || !matches!(&current.identity, Evidence::Known(i) if self.tells_apart(i.birth_ns))
        {
            return Err(stale());
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.entry(&target)?.anchored())
            .map_err(error)?;
        // A read-only shortcut cannot be tagged again. Its recorded identity,
        // digest and destination prove that the original inode reached the target.
        if crate::projections::workspace(&record.remote) {
            let meta = file.metadata().map_err(error)?;
            if record.parent_identity.as_ref()
                == Some(&self.parent_identity(record.local.path.as_deref().ok_or_else(invalid)?)?)
                && record.destination_parent_identity.as_ref()
                    == Some(&self.parent_identity(&target)?)
                && meta.mode() & 0o777 == 0o444
                && meta.nlink() == 1
                && current.identity
                    == Evidence::Known(LocalIdentity {
                        device_id: meta.dev(),
                        inode: meta.ino(),
                        mount_id: None,
                        birth_ns: birth_ns(&meta),
                    })
            {
                return Ok(Some(current));
            }
            return Err(stale());
        }
        let mut marker = vec![0u8; record.execution_id.0.len()];
        let n = unsafe {
            libc::fgetxattr(
                file.as_raw_fd(),
                c"user.drivesync.execution".as_ptr(),
                marker.as_mut_ptr().cast(),
                marker.len(),
            )
        };
        if n != marker.len() as isize || marker != record.execution_id.0.as_bytes() {
            return Err(stale());
        }
        Ok(Some(current))
    }
    pub fn execute(
        &self,
        request: &ExecuteOperationRequest,
        journal: Option<&dyn super::journal::ExecutionJournal>,
    ) -> Result<AppliedEffect, OperatorError> {
        let op = &request.operation;
        let path = op.local_path.as_deref().ok_or_else(invalid)?;
        let local = match op.action {
            OperationAction::CreateLocalDirectory => activity::measured(
                Phase::CreateDirectory,
                State::Waiting(Wait::LocalIo),
                || self.create_staged_directory(request, journal.ok_or_else(stale)?),
            )?,
            OperationAction::RenameLocal | OperationAction::MoveLocal => {
                self.check(&request.local)?;
                let target = Self::movement_target(&request.operation)?;
                let source_parent = self.parent_identity(path)?;
                let destination_parent = self.parent_identity(&target)?;
                if let Some(journal) = journal {
                    let record = journal.record();
                    if record.parent_identity.as_ref() != Some(&source_parent)
                        || record.destination_parent_identity.as_ref() != Some(&destination_parent)
                    {
                        return Err(stale());
                    }
                }
                let file = OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(self.entry(path)?.anchored())
                    .map_err(error)?;
                let meta = file.metadata().map_err(error)?;
                if meta.is_file() && meta.nlink() != 1 {
                    return Err(stale());
                }
                if request.local.identity
                    != Evidence::Known(LocalIdentity {
                        device_id: meta.dev(),
                        inode: meta.ino(),
                        mount_id: None,
                        birth_ns: birth_ns(&meta),
                    })
                {
                    return Err(stale());
                }
                if !self.tells_apart(birth_ns(&meta)) {
                    return Err(stale());
                }
                let marker = request.execution_id.0.as_bytes();
                if crate::projections::workspace(&request.remote) {
                    if meta.mode() & 0o777 != 0o444 {
                        return Err(stale());
                    }
                } else if unsafe {
                    libc::fsetxattr(
                        file.as_raw_fd(),
                        c"user.drivesync.execution".as_ptr(),
                        marker.as_ptr().cast(),
                        marker.len(),
                        0,
                    )
                } != 0
                {
                    return Err(error(std::io::Error::last_os_error()));
                }
                file.sync_all().map_err(error)?;
                let source = self.entry(path)?;
                let dest = self.entry(&target)?;
                if source_parent != self.parent_identity(path)?
                    || destination_parent != self.parent_identity(&target)?
                    || stamp(&std::fs::symlink_metadata(source.anchored()).map_err(error)?)
                        != stamp(&file.metadata().map_err(error)?)
                {
                    return Err(stale());
                }
                activity::applied(Phase::MoveLocal, || {
                    rename(&source, &dest, libc::RENAME_NOREPLACE)
                })?;
                source.parent.sync_all().map_err(|e| error(e).uncertain())?;
                dest.parent.sync_all().map_err(|e| error(e).uncertain())?;
                if destination_parent != self.parent_identity(&target)? {
                    return Err(stale().uncertain());
                }
                let observed = self.observe(&target).map_err(OperatorError::uncertain)?;
                if observed.identity != request.local.identity
                    || observed.kind != request.local.kind
                    || observed.checksum != request.local.checksum
                    || observed.size != request.local.size
                {
                    return Err(stale().uncertain());
                }
                observed
            }
            OperationAction::RemoveLocal => self.remove_to_trash(request, journal)?,
            _ => return Err(OperatorError::new(OperatorErrorKind::UnsupportedOperation)),
        };
        Ok(AppliedEffect {
            local: Some(local),
            remote: None,
            remote_id: op.remote_id.clone(),
            verified: true,
        })
    }
    /// Publishes a verified replacement atomically and retains the displaced version.
    pub fn install(
        &self,
        request: &ExecuteOperationRequest,
        bytes: &mut File,
        journal: Option<&dyn super::journal::ExecutionJournal>,
    ) -> Result<LocalState, OperatorError> {
        self.install_with_trash(request, bytes, trash::prepare_replacement, journal)
    }
    #[cfg(test)]
    pub(in crate::orchestrator::operations) fn install_with_test_trash(
        &self,
        request: &ExecuteOperationRequest,
        bytes: &mut File,
        data: &StdPath,
        journal: &dyn super::journal::ExecutionJournal,
    ) -> Result<LocalState, OperatorError> {
        self.install_with_trash(
            request,
            bytes,
            |source, original| trash::prepare_replacement_to(source, original, data),
            Some(journal),
        )
    }
    fn install_with_trash(
        &self,
        request: &ExecuteOperationRequest,
        bytes: &mut File,
        prepare: impl FnOnce(&Entry, &StdPath) -> Result<Option<trash::TrashDestination>, OperatorError>,
        journal: Option<&dyn super::journal::ExecutionJournal>,
    ) -> Result<LocalState, OperatorError> {
        let path = request
            .operation
            .local_path
            .as_deref()
            .ok_or_else(invalid)?;
        if request.operation.action == OperationAction::Materialize {
            self.check_absent(&Self::materialization_target(&request.operation)?)?;
        }
        let dest = self.entry(path)?;
        let stage_path = path.with_file_name(format!(
            ".drivesync-transfer-{}",
            execution_key(&request.execution_id)
        ));
        let stage = self.entry(&stage_path)?;
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(stage.anchored())
            .map_err(error)?;
        bytes.rewind().map_err(error)?;
        let mut copy = Span::start(Phase::CopyLocal, State::Waiting(Wait::LocalIo));
        let copied = std::io::copy(bytes, &mut output).map_err(|e| error(e).uncertain());
        if let Ok(written) = copied {
            copy.progress(
                Progress::Bytes(Bytes {
                    written: Some(written),
                    total: match request.remote.size {
                        Evidence::Known(total)
                            if request.operation.action != OperationAction::CreateLocalShortcut =>
                        {
                            Some(total)
                        }
                        _ => None,
                    },
                    ..Bytes::default()
                }),
                true,
            );
        }
        copy.result(&copied);
        copied?;
        activity::measured(Phase::PrepareLocal, State::Waiting(Wait::LocalIo), || {
            output
                .flush()
                .and_then(|_| output.sync_all())
                .map_err(|e| error(e).uncertain())
        })?;
        if matches!(
            request.operation.action,
            OperationAction::Download
                | OperationAction::UpdateLocalContent
                | OperationAction::CreateLocalShortcut
                | OperationAction::CreatePlaceholder
                | OperationAction::Materialize
        ) && journal.is_some()
        {
            let journal = journal.ok_or_else(stale)?;
            self.mark_stage(&output, request, &stage_path, journal)?;
        }
        if matches!(
            request.operation.action,
            OperationAction::CreateLocalShortcut
        ) {
            output
                .set_permissions(std::fs::Permissions::from_mode(0o444))
                .and_then(|_| output.sync_all())
                .map_err(|e| error(e).uncertain())?;
        }
        let phase = if matches!(
            request.operation.action,
            OperationAction::UpdateLocalContent | OperationAction::Materialize
        ) {
            Phase::ReplaceLocal
        } else {
            Phase::PublishLocal
        };
        let mut publication = Span::start(phase, State::Running);
        let result = publication.within_sync(|| {
            if let Some(journal) = journal {
                journal.check_current().map_err(OperatorError::uncertain)?;
            }
            if matches!(
                request.operation.action,
                OperationAction::UpdateLocalContent | OperationAction::Materialize
            ) {
                self.check(&request.local)?;
                let trash = prepare(&stage, &self.absolute.join(path))?;
                self.check(&request.local)?;
                // Report the old destination as moved out before the new file moves in.
                // Directory monitors can otherwise remove the newly published entry
                // when they process the exchange's second pair of move events.
                rename(&dest, &stage, libc::RENAME_EXCHANGE)?;
                publication.effect(Effect::Applied, false);
                if let Some(trash) = trash {
                    trash.commit(&stage).map_err(OperatorError::uncertain)?;
                } else {
                    // The reserved staging path retains the previous inode when trash is on
                    // another mount. Its location is recorded in the execution journal.
                    let retained = self
                        .observe(&stage_path)
                        .map_err(OperatorError::uncertain)?;
                    if !trash::same_retained_content(&retained, &request.local) {
                        return Err(stale().uncertain());
                    }
                }
            } else {
                rename(&stage, &dest, libc::RENAME_NOREPLACE)?;
                publication.effect(Effect::Applied, false);
            }
            dest.parent
                .sync_all()
                .map_err(|error_| error(error_).uncertain())?;
            let local = self.observe(path).map_err(OperatorError::uncertain)?;

            if request.operation.action == OperationAction::Materialize {
                self.finish_materialization(&request.operation, &local)
                    .map_err(OperatorError::uncertain)
            } else {
                Ok(local)
            }
        });
        publication.finish(match &result {
            Ok(_) => Outcome::Complete,
            Err(error) if error.effect != crate::models::ExecutionEffect::NotApplied => {
                Outcome::Unconfirmed
            }
            Err(_) => Outcome::Failed,
        });
        result
    }
}
use std::io::Seek;
type Stamp = (u64, u64, u64, i64, i64, i64, i64);
pub(super) fn stamp(meta: &std::fs::Metadata) -> Stamp {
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
pub(super) fn execution_key(id: &Id) -> String {
    format!("{:x}", Sha256::digest(id.0.as_bytes()))
}
fn rename(source: &Entry, dest: &Entry, flags: u32) -> Result<(), OperatorError> {
    if unsafe {
        libc::renameat2(
            source.parent.as_raw_fd(),
            source.name.as_ptr(),
            dest.parent.as_raw_fd(),
            dest.name.as_ptr(),
            flags,
        )
    } != 0
    {
        return Err(io_error("renameat2", std::io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{request, setup, Sandbox};
    use super::*;
    #[test]
    fn exclusive_scratch_is_anonymous_and_independent() {
        let sandbox = Sandbox::new();
        let executor = setup(&sandbox);
        let mut a = executor
            .filesystem
            .temporary_result(Err(std::io::Error::from_raw_os_error(libc::EOPNOTSUPP)))
            .unwrap();
        let mut b = executor
            .filesystem
            .temporary_result(Err(std::io::Error::from_raw_os_error(libc::EINVAL)))
            .unwrap();
        assert_eq!(a.metadata().unwrap().nlink(), 0);
        assert_eq!(b.metadata().unwrap().nlink(), 0);
        assert_ne!(a.metadata().unwrap().ino(), b.metadata().unwrap().ino());
        a.write_all(b"first").unwrap();
        b.write_all(b"second").unwrap();
        a.rewind().unwrap();
        let mut bytes = Vec::new();
        a.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"first");
        assert!(!std::fs::read_dir(&executor.config.local_root)
            .unwrap()
            .any(|e| e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".drivesync-transfer-scratch-")));
    }
    #[test]
    fn io_failure_preserves_operation_and_errno() {
        let failure = io_error(
            "openat(O_TMPFILE)",
            std::io::Error::from_raw_os_error(libc::EACCES),
        )
        .failure();
        assert!(failure.message.contains("openat(O_TMPFILE)"));
        assert!(failure.message.contains("os error 13"));
        assert!(!failure.retryable);
        let sandbox = Sandbox::new();
        let executor = setup(&sandbox);
        for errno in [libc::EACCES, libc::ENOSPC, libc::EROFS, libc::EIO] {
            let failure = executor
                .filesystem
                .temporary_result(Err(std::io::Error::from_raw_os_error(errno)))
                .unwrap_err();
            assert!(failure
                .failure()
                .message
                .contains(&format!("os error {errno}")));
        }
    }
    #[test]
    fn a_source_replaced_while_it_opens_is_never_another_content() {
        let sandbox = Sandbox::new();
        let executor = setup(&sandbox);
        let fs = &executor.filesystem;
        let root = &executor.config.local_root;
        let mut opened = 0;
        for turn in 0..400u32 {
            std::fs::write(root.join("file"), b"first").unwrap();
            std::fs::write(root.join("next"), b"other").unwrap();
            let expected = fs.observe(StdPath::new("file")).unwrap();
            let source = std::thread::scope(|scope| {
                scope.spawn(|| {
                    std::thread::sleep(std::time::Duration::from_micros(u64::from(turn % 100)));
                    std::fs::rename(root.join("next"), root.join("file")).unwrap();
                });
                fs.source(&expected)
            });
            if let Ok((mut file, _)) = source {
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes).unwrap();
                assert_eq!(bytes, b"first");
                opened += 1;
            }
        }
        assert!(opened > 0);
    }
    #[test]
    fn replacement_preserves_old_bytes_in_isolated_trash() {
        let sandbox = Sandbox::new();
        let executor = setup(&sandbox);
        std::fs::write(executor.config.local_root.join("file"), b"old version").unwrap();
        let request = request(&executor, OperationAction::UpdateLocalContent);
        let mut downloaded = executor.filesystem.temporary().unwrap();
        downloaded.write_all(b"new version").unwrap();
        executor
            .filesystem
            .install_with_trash(
                &request,
                &mut downloaded,
                |source, original| trash::prepare_replacement_to(source, original, &sandbox.0),
                None,
            )
            .unwrap();
        assert_eq!(
            std::fs::read(executor.config.local_root.join("file")).unwrap(),
            b"new version"
        );
        let old = std::fs::read_dir(sandbox.0.join("Trash/files"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(std::fs::read(old).unwrap(), b"old version");
    }
    #[test]
    fn replacement_reports_destination_departure_before_arrival() {
        let sandbox = Sandbox::new();
        let executor = setup(&sandbox);
        let root = &executor.config.local_root;
        std::fs::write(root.join("file"), b"old version").unwrap();
        let request = request(&executor, OperationAction::UpdateLocalContent);
        let mut downloaded = executor.filesystem.temporary().unwrap();
        downloaded.write_all(b"new version").unwrap();
        let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
        assert!(fd >= 0);
        let mut watch = unsafe { File::from_raw_fd(fd) };
        let path = CString::new(root.as_os_str().as_bytes()).unwrap();
        assert!(
            unsafe {
                libc::inotify_add_watch(fd, path.as_ptr(), libc::IN_MOVED_FROM | libc::IN_MOVED_TO)
            } >= 0
        );
        executor
            .filesystem
            .install_with_trash(
                &request,
                &mut downloaded,
                |source, original| trash::prepare_replacement_to(source, original, &sandbox.0),
                None,
            )
            .unwrap();
        let mut buffer = [0u8; 8192];
        let count = watch.read(&mut buffer).unwrap();
        let mut offset = 0;
        let mut events = Vec::new();
        while offset < count {
            let event = unsafe {
                std::ptr::read_unaligned(buffer[offset..].as_ptr().cast::<libc::inotify_event>())
            };
            let start = offset + std::mem::size_of::<libc::inotify_event>();
            let end = start + event.len as usize;
            let name = buffer[start..end].split(|byte| *byte == 0).next().unwrap();
            if name == b"file" {
                events.push(event.mask);
            }
            offset = end;
        }
        assert_eq!(events, [libc::IN_MOVED_FROM, libc::IN_MOVED_TO]);
    }
    #[test]
    #[ignore = "requires a separate writable trash mount, supplied by the Flatpak verification environment"]
    fn replacement_across_trash_mount_preserves_both_versions() {
        let sandbox = Sandbox::new();
        let executor = setup(&sandbox);
        let file = executor.config.local_root.join("file");
        std::fs::write(&file, b"old version").unwrap();
        let request = request(&executor, OperationAction::UpdateLocalContent);
        let mut downloaded = executor.filesystem.temporary().unwrap();
        downloaded.write_all(b"new version").unwrap();
        let data = PathBuf::from(std::env::var_os("DRIVESYNC_TEST_TRASH_DATA").unwrap());
        executor
            .filesystem
            .install_with_trash(
                &request,
                &mut downloaded,
                |source, original| trash::prepare_replacement_to(source, original, &data),
                None,
            )
            .unwrap();
        assert_eq!(std::fs::read(file).unwrap(), b"new version");
        let retained = executor
            .config
            .local_root
            .join(Filesystem::stage_path(&request).unwrap());
        assert_eq!(std::fs::read(retained).unwrap(), b"old version");
    }
    #[test]
    fn unavailable_trash_refuses_replacement_before_exchange() {
        let sandbox = Sandbox::new();
        let executor = setup(&sandbox);
        std::fs::write(executor.config.local_root.join("file"), b"old version").unwrap();
        let request = request(&executor, OperationAction::UpdateLocalContent);
        let mut downloaded = executor.filesystem.temporary().unwrap();
        downloaded.write_all(b"new version").unwrap();
        assert!(executor
            .filesystem
            .install_with_trash(
                &request,
                &mut downloaded,
                |source, original| {
                    trash::prepare_replacement_to(source, original, &sandbox.0.join("unavailable"))
                },
                None
            )
            .is_err());
        assert_eq!(
            std::fs::read(executor.config.local_root.join("file")).unwrap(),
            b"old version"
        );
    }
}
