//! Persistent admission proof, independent of the runtime identity held by the writer lease.
use super::{directory, directory_handle, unavailable};
use crate::{
    connection::{synchronization, EngineResult},
    models::{LocalIdentity, SyncRootId},
    SynchronizationErrorKind,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Identity {
    Btrfs {
        filesystem: [u8; 16],
        subvolume: u64,
        inode: u64,
        birth_ns: u128,
    },
    /// Durable authorization identity, independent of transient FUSE attributes.
    DocumentPortal {
        document: Vec<u8>,
        subpath: Vec<Vec<u8>>,
    },
    Native(LocalIdentity),
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    scope: String,
    token: [u8; 32],
    identity: Identity,
}

#[repr(C)]
struct FilesystemInfo {
    max_id: u64,
    num_devices: u64,
    fsid: [u8; 16],
    remaining: [u8; 992],
}

#[repr(C)]
struct InodeLookup {
    tree_id: u64,
    object_id: u64,
    name: [u8; 4080],
}

fn identity(root: &File, runtime: &LocalIdentity, admitted_path: &Path) -> EngineResult<Identity> {
    // FUSE may expose a disconnected dentry as " (deleted)" via /proc/self/fd
    // even while the admitted name still resolves to this inode. Use the path
    // opened component-by-component by WriterLease, never the diagnostic fd link.
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // A successful fstatfs initializes the output buffer.
    if unsafe { libc::fstatfs(root.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return Err(unavailable());
    }
    let filesystem = unsafe { stat.assume_init() }.f_type;
    if filesystem == libc::FUSE_SUPER_MAGIC {
        if let Some((document, subpath)) = document_portal_path(admitted_path) {
            return Ok(Identity::DocumentPortal { document, subpath });
        }
    }
    if filesystem != libc::BTRFS_SUPER_MAGIC {
        return Ok(Identity::Native(runtime.clone()));
    }

    // Linux UAPI: FS_INFO returns the filesystem UUID. INO_LOOKUP with tree 0
    // and object BTRFS_FIRST_FREE_OBJECTID returns the descriptor's subvolume.
    let mut fs_info = FilesystemInfo {
        max_id: 0,
        num_devices: 0,
        fsid: [0; 16],
        remaining: [0; 992],
    };
    let mut lookup = InodeLookup {
        tree_id: 0,
        object_id: 256,
        name: [0; 4080],
    };
    let fd = root.as_raw_fd();
    if unsafe { libc::ioctl(fd, libc::_IOR::<FilesystemInfo>(0x94, 31), &mut fs_info) } != 0
        || unsafe { libc::ioctl(fd, libc::_IOWR::<InodeLookup>(0x94, 18), &mut lookup) } != 0
        || fs_info.fsid == [0; 16]
        || lookup.tree_id == 0
    {
        return Err(unavailable());
    }
    Ok(Identity::Btrfs {
        filesystem: fs_info.fsid,
        subvolume: lookup.tree_id,
        inode: runtime.inode,
        birth_ns: runtime.birth_ns.ok_or_else(unavailable)?,
    })
}

fn document_portal_path(path: &Path) -> Option<(Vec<u8>, Vec<Vec<u8>>)> {
    use std::os::unix::ffi::OsStrExt;
    let mut mounts = vec![PathBuf::from("/run/flatpak/doc")];
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
        mounts.push(PathBuf::from(runtime).join("doc"));
    }
    for mount in mounts {
        let Ok(relative) = path.strip_prefix(mount) else {
            continue;
        };
        let parts: Vec<_> = relative
            .components()
            .filter_map(|part| match part {
                std::path::Component::Normal(name) => Some(name.as_bytes().to_vec()),
                _ => None,
            })
            .collect();
        if let Some((document, subpath)) = parts.split_first() {
            if !document.is_empty() {
                return Some((document.clone(), subpath.to_vec()));
            }
        }
    }
    None
}

pub(super) fn supports_missing_birth_time(root: &File, admitted_path: &Path) -> bool {
    #[cfg(test)]
    if crate::models::births_withheld() {
        return true;
    }
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    (unsafe { libc::fstatfs(root.as_raw_fd(), stat.as_mut_ptr()) }) == 0
        && unsafe { stat.assume_init() }.f_type == libc::FUSE_SUPER_MAGIC
        && document_portal_path(admitted_path).is_some()
}

pub(super) fn is_document_portal_identity(root: &File, admitted_path: &Path) -> bool {
    #[cfg(test)]
    if crate::models::births_withheld() {
        return true;
    }
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    (unsafe { libc::fstatfs(root.as_raw_fd(), stat.as_mut_ptr()) }) == 0
        && unsafe { stat.assume_init() }.f_type == libc::FUSE_SUPER_MAGIC
        && document_portal_path(admitted_path).is_some()
}

fn changed() -> crate::EngineError {
    synchronization::error(SynchronizationErrorKind::LocalRootIdentityChanged)
}

fn saved_identity_matches(saved: &Identity, current: &Identity) -> bool {
    saved == current
}

fn fd_path(directory: &File, name: &str) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd())).join(name)
}

fn read(path: &Path) -> EngineResult<Option<Vec<u8>>> {
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(changed()),
    };
    let meta = file.metadata().map_err(|_| changed())?;
    if !meta.is_file()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o077 != 0
        || meta.nlink() != 1
    {
        return Err(changed());
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(4097)
        .read_to_end(&mut bytes)
        .map_err(|_| changed())?;
    if bytes.len() > 4096 {
        return Err(changed());
    }
    Ok(Some(bytes))
}

fn random() -> io::Result<[u8; 32]> {
    let mut token = [0; 32];
    File::open("/dev/urandom")?.read_exact(&mut token)?;
    Ok(token)
}

fn publish(directory: &File, target: &Path, binding: &Binding) -> EngineResult<()> {
    let bytes = serde_json::to_vec(binding).map_err(|_| unavailable())?;
    let random = random().map_err(|_| unavailable())?;
    let name: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let temp = fd_path(directory, &format!(".binding-{name}"));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)
        .map_err(|_| unavailable())?;
    let result = (|| -> io::Result<()> {
        file.write_all(&bytes)?;
        file.sync_all()?;
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let from = CString::new(temp.as_os_str().as_bytes())?;
        let to = CString::new(target.as_os_str().as_bytes())?;
        if unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        directory.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map_err(|_| unavailable())
}

pub(super) fn verify(
    root: &File,
    runtime: &LocalIdentity,
    admitted_path: &Path,
    storage: &Path,
    scope: &SyncRootId,
    has_inventory: bool,
) -> EngineResult<()> {
    if !storage.exists() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(storage)
            .map_err(|_| unavailable())?;
    }
    let storage = directory_handle(storage)?;
    let saved_path = fd_path(&storage, &format!("scope-{}.json", scope.0));
    let saved: Option<Binding> = read(&saved_path)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| changed()))
        .transpose()?;
    // A folder that this scope left is taken back with the proof it had.
    let released_path = fd_path(&storage, &released_name(&scope.0));
    let released: Option<Binding> = match saved {
        Some(_) => None,
        None => read(&released_path)?
            .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| changed()))
            .transpose()?,
    };
    if saved.is_none() && released.is_none() && has_inventory {
        return Err(unavailable());
    }
    let identity = identity(root, runtime, admitted_path)?;
    if saved.as_ref().or(released.as_ref()).is_some_and(|binding| {
        binding.scope != scope.0 || !saved_identity_matches(&binding.identity, &identity)
    }) {
        return Err(changed());
    }

    let metadata = fd_path(root, ".drivesync");
    if saved.is_none() {
        match fs::DirBuilder::new().mode(0o700).create(&metadata) {
            Ok(()) => root.sync_all().map_err(|_| unavailable())?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(unavailable()),
        }
    }
    let metadata = directory(&metadata).map_err(|_| changed())?;
    let attributes = metadata.metadata().map_err(|_| changed())?;
    if attributes.uid() != unsafe { libc::geteuid() } || attributes.mode() & 0o077 != 0 {
        return Err(changed());
    }
    let marker_path = fd_path(&metadata, &format!("root-{}.json", scope.0));
    let marker: Option<Binding> = read(&marker_path)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| changed()))
        .transpose()?;
    if let Some(binding) = saved {
        return if marker.as_ref() == Some(&binding) {
            Ok(())
        } else {
            Err(changed())
        };
    }

    let marker = match marker {
        Some(marker) if marker.scope == scope.0 && marker.identity == identity => marker,
        Some(_) => return Err(changed()),
        None => {
            let marker = match released {
                Some(released) => released,
                None => Binding {
                    scope: scope.0.clone(),
                    token: random().map_err(|_| unavailable())?,
                    identity,
                },
            };
            publish(&metadata, &marker_path, &marker)?;
            marker
        }
    };
    publish(&storage, &saved_path, &marker)?;
    let _ = fs::remove_file(&released_path);
    Ok(())
}

fn released_name(scope: &str) -> String {
    format!("released-{scope}.json")
}

/// Proofs of folders that were left, for the ones whose identity is `identity`.
fn released(storage: &File, identity: &Identity) -> EngineResult<Vec<SyncRootId>> {
    Ok(fs::read_dir(fd_path(storage, "."))
        .map_err(|_| unavailable())?
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            let scope = name.strip_prefix("released-")?.strip_suffix(".json")?;
            let bytes = read(&fd_path(storage, &name)).ok()??;
            let binding: Binding = serde_json::from_slice(&bytes).ok()?;
            (binding.scope == scope && binding.identity == *identity)
                .then(|| SyncRootId(scope.to_owned()))
        })
        .collect())
}

/// Keeps the proof of these scopes only in private storage. Their markers equal it.
fn retire(
    metadata: &File,
    storage: &File,
    scopes: impl IntoIterator<Item = SyncRootId>,
) -> EngineResult<()> {
    for scope in scopes {
        let marker_path = fd_path(metadata, &format!("root-{}.json", scope.0));
        let released_path = fd_path(storage, &released_name(&scope.0));
        let marker: Binding = read(&marker_path)?
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .ok_or_else(changed)?;
        if read(&released_path)?.is_none() {
            publish(storage, &released_path, &marker)?;
        }
        fs::remove_file(&marker_path).map_err(|_| unavailable())?;
        fs::remove_file(fd_path(storage, &format!("scope-{}.json", scope.0)))
            .map_err(|_| unavailable())?;
    }
    Ok(())
}

/// Takes the markers of `former` connections out of a folder that another one synchronizes now.
pub(super) fn retire_former(
    root: &File,
    runtime: &LocalIdentity,
    admitted_path: &Path,
    storage: &Path,
    former: &std::collections::BTreeSet<SyncRootId>,
) -> EngineResult<()> {
    let marked = marked(root, runtime, admitted_path, storage)?;
    retire(
        &directory(&fd_path(root, ".drivesync"))?,
        &directory_handle(storage)?,
        marked.into_iter().filter(|scope| former.contains(scope)),
    )
}

/// Takes the private directory out of a folder that is no longer synchronized. The proof stays
/// in private storage, so connecting the folder again still recognizes it. Anything that may be
/// the only copy of user content, such as the versions kept by a conflict, is left in place, and
/// so is everything while another proof remains in the folder.
pub(super) fn release(
    root: &File,
    runtime: &LocalIdentity,
    admitted_path: &Path,
    storage: &Path,
) -> EngineResult<()> {
    let marked = marked(root, runtime, admitted_path, storage)?;
    let storage = directory_handle(storage)?;
    let private = fd_path(root, ".drivesync");
    let metadata = directory(&private)?;
    retire(&metadata, &storage, marked)?;
    let marked_elsewhere = fs::read_dir(fd_path(&metadata, "."))
        .map_err(|_| unavailable())?
        .any(|entry| {
            entry.map_or(true, |entry| {
                entry.file_name().to_string_lossy().starts_with("root-")
            })
        });
    if marked_elsewhere {
        return Ok(());
    }
    // Incomplete downloads are received again from the service.
    if let Ok(downloads) = directory(&fd_path(&metadata, "downloads")) {
        for entry in fs::read_dir(fd_path(&downloads, "."))
            .map_err(|_| unavailable())?
            .flatten()
        {
            let _ = fs::remove_file(fd_path(&downloads, &entry.file_name().to_string_lossy()));
        }
    }
    // Only empty directories go.
    for name in ["downloads", "conflicts"] {
        let _ = fs::remove_dir(fd_path(&metadata, name));
    }
    let _ = fs::remove_dir(&private);
    root.sync_all().map_err(|_| unavailable())
}

/// Scopes proven to have synchronized this folder: the ones marked in it, and the ones that
/// left it.
pub(super) fn proven(
    root: &File,
    runtime: &LocalIdentity,
    admitted_path: &Path,
    storage: &Path,
) -> std::collections::BTreeSet<SyncRootId> {
    let mut scopes = marked(root, runtime, admitted_path, storage).unwrap_or_default();
    let left = || {
        released(
            &directory_handle(storage)?,
            &identity(root, runtime, admitted_path)?,
        )
    };
    scopes.extend(left().unwrap_or_default());
    scopes
}

/// Scopes whose marker in this folder still equals the proof saved in private storage, for
/// the folder's current identity. An unreadable or differing marker proves nothing.
fn marked(
    root: &File,
    runtime: &LocalIdentity,
    admitted_path: &Path,
    storage: &Path,
) -> EngineResult<std::collections::BTreeSet<SyncRootId>> {
    let storage = directory_handle(storage)?;
    let identity = identity(root, runtime, admitted_path)?;
    let metadata = directory(&fd_path(root, ".drivesync"))?;
    let attributes = metadata.metadata().map_err(|_| unavailable())?;
    if attributes.uid() != unsafe { libc::geteuid() } || attributes.mode() & 0o077 != 0 {
        return Err(changed());
    }
    let binding =
        |path: PathBuf| -> Option<Binding> { serde_json::from_slice(&read(&path).ok()??).ok() };
    Ok(fs::read_dir(fd_path(&metadata, "."))
        .map_err(|_| unavailable())?
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            let scope = name.strip_prefix("root-")?.strip_suffix(".json")?;
            let marker = binding(fd_path(&metadata, &name))?;
            let saved = binding(fd_path(&storage, &format!("scope-{scope}.json")))?;
            (marker == saved && marker.scope == scope && marker.identity == identity)
                .then(|| SyncRootId(scope.to_owned()))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_identity_uses_document_id_and_relative_root() {
        assert_eq!(
            document_portal_path(Path::new("/run/flatpak/doc/ab12/folder")),
            Some((b"ab12".to_vec(), vec![b"folder".to_vec()]))
        );
        assert_eq!(
            document_portal_path(Path::new("/run/flatpak/doc/ab12")),
            Some((b"ab12".to_vec(), Vec::new()))
        );
        assert_eq!(document_portal_path(Path::new("/home/user/folder")), None);
    }

    #[test]
    fn portal_reference_survives_transient_inode_changes_but_not_reference_changes() {
        let portal = Identity::DocumentPortal {
            document: b"persistent-document".to_vec(),
            subpath: vec![b"selected".to_vec(), b"folder".to_vec()],
        };
        let remounted = Identity::DocumentPortal {
            document: b"persistent-document".to_vec(),
            subpath: vec![b"selected".to_vec(), b"folder".to_vec()],
        };
        // Remounts preserve the durable authorization identity.
        assert_eq!(portal, remounted);
        assert!(saved_identity_matches(&portal, &remounted));

        let replaced_document = Identity::DocumentPortal {
            document: b"different-document".to_vec(),
            subpath: vec![b"selected".to_vec(), b"folder".to_vec()],
        };
        let replaced_subpath = Identity::DocumentPortal {
            document: b"persistent-document".to_vec(),
            subpath: vec![b"selected".to_vec(), b"other".to_vec()],
        };
        assert!(!saved_identity_matches(&portal, &replaced_document));
        assert!(!saved_identity_matches(&portal, &replaced_subpath));

        let serialized = serde_json::to_value(&portal).unwrap();
        assert!(serialized["DocumentPortal"].get("inode").is_none());
        assert!(serialized["DocumentPortal"]
            .get("transient_inode")
            .is_none());
    }
}
