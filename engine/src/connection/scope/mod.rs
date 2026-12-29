//! Linux writer exclusion and durable scope/root identity; no synchronization effects occur here.
mod binding;

use super::*;
use crate::models::{LocalIdentity, SyncRootId};
use crate::SynchronizationErrorKind;
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    os::{
        fd::AsRawFd,
        linux::net::SocketAddrExt,
        unix::{
            fs::{MetadataExt, OpenOptionsExt},
            net::{SocketAddr, UnixListener},
        },
    },
    path::{Component, Path},
};
/// Held for the entire source/worker lifetime, including uncertain effect recovery.
pub(super) struct WriterLease {
    _directories: Vec<File>,
    admitted_path: std::path::PathBuf,
    _provider: ProviderLease,
    pub(super) identity: LocalIdentity,
}

fn unavailable() -> EngineError {
    synchronization::error(SynchronizationErrorKind::LocalRootUnavailable)
}
fn in_use() -> EngineError {
    synchronization::error(SynchronizationErrorKind::RootInUse)
}
fn directory(path: &Path) -> EngineResult<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|cause| {
            let mut error = unavailable();
            error.message = format!("Open root directory {}: {cause}", path.display());
            error
        })
}
fn lock(file: &File, mode: i32) -> EngineResult<()> {
    if unsafe { libc::flock(file.as_raw_fd(), mode | libc::LOCK_NB) } == 0 {
        return Ok(());
    }
    if std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock {
        Err(in_use())
    } else {
        Err(unavailable())
    }
}
/// Keeps other processes from synchronizing the same service account. The selected folders of
/// one account share it, and each of them still excludes other writers from its own root.
pub(super) type ProviderLease = Arc<UnixListener>;

fn provider_lease(provider: &str, subject: &str) -> EngineResult<ProviderLease> {
    // Abstract sockets are shared by the manifest's shared network namespace, including Flatpak.
    // Framing prevents ambiguous provider/subject concatenation; no account metadata is exposed.
    let mut hash = Sha256::new();
    for bytes in [provider.as_bytes(), subject.as_bytes()] {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    let name = format!(
        "drivesync-writer-{}-{:x}",
        unsafe { libc::geteuid() },
        hash.finalize()
    );
    let address = SocketAddr::from_abstract_name(name.as_bytes()).map_err(|_| unavailable())?;
    let listener = UnixListener::bind_addr(&address).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AddrInUse {
            in_use()
        } else {
            unavailable()
        }
    })?;
    Ok(Arc::new(listener))
}
impl WriterLease {
    #[cfg(test)]
    pub(super) fn acquire(root: &Path, provider: &str, subject: &str) -> EngineResult<Self> {
        Self::acquire_shared(root, provider, subject, &Default::default())
    }
    /// `shared` holds the provider lease of the account while one of its folders does.
    pub(super) fn acquire_shared(
        root: &Path,
        provider: &str,
        subject: &str,
        shared: &Mutex<std::sync::Weak<UnixListener>>,
    ) -> EngineResult<Self> {
        let mut directories = vec![];
        let mut parent = directory(Path::new("/"))?;
        let parts: Vec<_> = root.components().skip(1).collect();
        if parts.is_empty() {
            return Err(unavailable());
        }
        for part in parts {
            lock(&parent, libc::LOCK_SH)?;
            let Component::Normal(name) = part else {
                return Err(unavailable());
            };
            let child = directory(
                &std::path::PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd()))
                    .join(name),
            )?;
            directories.push(parent);
            parent = child;
        }
        lock(&parent, libc::LOCK_EX)?;
        let meta = parent.metadata().map_err(|_| unavailable())?;
        let identity = LocalIdentity {
            device_id: meta.dev(),
            inode: meta.ino(),
            mount_id: None,
            birth_ns: crate::models::birth_ns(&meta),
        };
        if identity.birth_ns.is_none() && !binding::supports_missing_birth_time(&parent, root) {
            return Err(unavailable());
        }
        directories.push(parent);
        let provider = {
            let mut shared = shared.lock().unwrap();
            match shared.upgrade() {
                Some(lease) => lease,
                None => {
                    let lease = provider_lease(provider, subject)?;
                    *shared = Arc::downgrade(&lease);
                    lease
                }
            }
        };
        Ok(Self {
            _directories: directories,
            admitted_path: root.to_owned(),
            _provider: provider,
            identity,
        })
    }
    /// First publication is create-only. Truncation, unsafe ownership and root replacement refuse startup.
    pub(super) fn bind(
        &self,
        directory: &Path,
        scope: &SyncRootId,
        has_inventory: bool,
    ) -> EngineResult<()> {
        binding::verify(
            self._directories
                .last()
                .expect("lease keeps the root descriptor"),
            &self.identity,
            &self.admitted_path,
            directory,
            scope,
            has_inventory,
        )
    }

    /// Every scope proven to have synchronized this folder, the current one included.
    pub(super) fn proven_scopes(&self, directory: &Path) -> std::collections::BTreeSet<SyncRootId> {
        binding::proven(
            self._directories
                .last()
                .expect("lease keeps the root descriptor"),
            &self.identity,
            &self.admitted_path,
            directory,
        )
    }

    /// Leaves no marker of these `former` connections in the folder; they stay proven.
    pub(super) fn retire(
        &self,
        directory: &Path,
        former: &std::collections::BTreeSet<SyncRootId>,
    ) -> EngineResult<()> {
        binding::retire_former(
            self._directories
                .last()
                .expect("lease keeps the root descriptor"),
            &self.identity,
            &self.admitted_path,
            directory,
            former,
        )
    }

    pub(super) fn has_document_portal_identity(&self) -> bool {
        binding::is_document_portal_identity(
            self._directories
                .last()
                .expect("lease keeps the root descriptor"),
            &self.admitted_path,
        )
    }
}

/// Scopes proven to have synchronized the folder at `root`, without excluding a writer: a
/// running session may hold it. Reads only, so it admits nothing.
pub(super) fn proven_scopes_at(
    root: &Path,
    storage: &Path,
) -> EngineResult<std::collections::BTreeSet<SyncRootId>> {
    let root_handle = directory(root)?;
    let meta = root_handle.metadata().map_err(|_| unavailable())?;
    let identity = LocalIdentity {
        device_id: meta.dev(),
        inode: meta.ino(),
        mount_id: None,
        birth_ns: crate::models::birth_ns(&meta),
    };
    Ok(binding::proven(&root_handle, &identity, root, storage))
}

/// Cleans up a folder that is no longer synchronized; does nothing while a session uses it.
/// The folder and its contents stay, and connecting it again still recognizes it.
pub(super) fn release(root: &Path, storage: &Path) -> EngineResult<()> {
    let root_handle = directory(root)?;
    // Shared, so that a session of a folder inside this one does not prevent it.
    lock(&root_handle, libc::LOCK_SH)?;
    let meta = root_handle.metadata().map_err(|_| unavailable())?;
    let identity = LocalIdentity {
        device_id: meta.dev(),
        inode: meta.ino(),
        mount_id: None,
        birth_ns: crate::models::birth_ns(&meta),
    };
    binding::release(&root_handle, &identity, root, storage)
}
fn directory_handle(path: &Path) -> EngineResult<File> {
    let mut parent = directory(Path::new("/"))?;
    for p in path.components().skip(1) {
        let Component::Normal(name) = p else {
            return Err(unavailable());
        };
        parent = directory(
            &std::path::PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd())).join(name),
        )?;
    }
    let m = parent.metadata().map_err(|_| unavailable())?;
    if m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o077 != 0 {
        return Err(unavailable());
    }
    Ok(parent)
}

#[cfg(test)]
mod tests {
    use super::*;
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    fn fixture() -> (std::path::PathBuf, String) {
        let key = format!(
            "stage11-leases-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let root = std::env::temp_dir().join(&key);
        std::fs::create_dir(&root).unwrap();
        for name in ["a", "a/child", "b"] {
            std::fs::create_dir(root.join(name)).unwrap();
        }
        (root, key)
    }
    /// Run prepare and resume in separate OS boots against an isolated granted root.
    #[test]
    #[ignore = "requires an actual OS reboot and persistent DRIVESYNC_REBOOT_TEST_DIRECTORY"]
    fn operating_system_reboot_preserves_admitted_inventory_scope() {
        use crate::inventory::{Inventory, InventoryConfig};
        let base =
            std::path::PathBuf::from(std::env::var_os("DRIVESYNC_REBOOT_TEST_DIRECTORY").unwrap());
        let phase = std::env::var("DRIVESYNC_REBOOT_TEST_PHASE").unwrap();
        let storage =
            std::path::PathBuf::from(std::env::var_os("DRIVESYNC_REBOOT_TEST_STORAGE").unwrap());
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
        let receipt = storage.join("reboot-receipt.json");
        let root = base.join("drivesync-os-reboot-root");
        let scope = SyncRootId("os-reboot-regression".into());
        if phase == "prepare" {
            assert!(!receipt.exists());
            std::fs::create_dir(&root).unwrap();
            std::fs::write(root.join("preserved.txt"), b"preserve across OS reboot").unwrap();
        } else {
            assert_eq!(phase, "resume");
            let saved: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&receipt).unwrap()).unwrap();
            assert_ne!(
                saved["boot"].as_str().unwrap(),
                boot,
                "application restart is not an OS reboot"
            );
        }
        let writer = WriterLease::acquire(&root, "test", "os-reboot-regression").unwrap();
        let inventory = Inventory::open(InventoryConfig {
            directory: storage.clone(),
            account_id: crate::AccountId("os-reboot-regression".into()),
        })
        .unwrap();
        writer.bind(&storage, &scope, phase == "resume").unwrap();
        inventory
            .rebind_admitted_scope(
                &scope,
                &writer.identity,
                binding::is_document_portal_identity(
                    writer._directories.last().expect("writer retains root"),
                    &root,
                ),
            )
            .unwrap();
        if phase == "prepare" {
            inventory
                .initial_scope(&scope, &writer.identity, true)
                .unwrap();
            std::fs::write(
                receipt,
                serde_json::to_vec(&serde_json::json!({"boot":boot,"identity":writer.identity}))
                    .unwrap(),
            )
            .unwrap();
        } else {
            assert!(inventory
                .initial_scope(&scope, &writer.identity, false)
                .unwrap());
        }
        assert_eq!(
            std::fs::read(root.join("preserved.txt")).unwrap(),
            b"preserve across OS reboot"
        );
    }

    #[test]
    fn writer_excludes_nested_alias_and_same_provider_but_allows_independent_accounts() {
        let _serial = SERIAL.lock().unwrap();
        let (base, subject) = fixture();
        let first = WriterLease::acquire(&base.join("a"), "test", &subject).unwrap();
        assert!(WriterLease::acquire(&base.join("a/child"), "test", "child").is_err());
        assert!(WriterLease::acquire(&base.join("a/child/.."), "test", "alias").is_err());
        assert!(WriterLease::acquire(&base.join("a/./"), "test", "same-inode-alias").is_err());
        assert!(WriterLease::acquire(&base.join("b"), "test", &subject).is_err());
        let other =
            WriterLease::acquire(&base.join("b"), "test", &format!("{subject}-other")).unwrap();
        std::os::unix::fs::symlink(base.join("a"), base.join("link")).unwrap();
        assert!(WriterLease::acquire(&base.join("link"), "test", "symlink").is_err());
        drop(other);
        drop(first);
        let child = WriterLease::acquire(&base.join("a/child"), "test", &subject).unwrap();
        assert!(WriterLease::acquire(&base.join("a"), "test", "parent").is_err());
        drop(child);
        std::fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn same_scope_reopens_but_replaced_root_is_refused_without_touching_either_tree() {
        let _serial = SERIAL.lock().unwrap();
        let (base, subject) = fixture();
        let storage = base.join("storage");
        let scope = SyncRootId("test-scope".into());
        let first = WriterLease::acquire(&base.join("a"), "test", &subject).unwrap();
        first.bind(&storage, &scope, false).unwrap();
        drop(first);
        let reopened = WriterLease::acquire(&base.join("a"), "test", &subject).unwrap();
        reopened.bind(&storage, &scope, false).unwrap();
        drop(reopened);
        std::fs::write(base.join("a/original"), b"preserved").unwrap();
        std::fs::rename(base.join("a"), base.join("preserved-root")).unwrap();
        std::fs::create_dir(base.join("a")).unwrap();
        let changed = WriterLease::acquire(&base.join("a"), "test", &subject).unwrap();
        assert!(changed.bind(&storage, &scope, false).is_err());
        drop(changed);
        assert_eq!(
            std::fs::read(base.join("preserved-root/original")).unwrap(),
            b"preserved"
        );
        assert_eq!(std::fs::read_dir(base.join("a")).unwrap().count(), 0);
        std::fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn bound_scope_rejects_missing_marker_and_refuses_old_proof_without_writes() {
        let _serial = SERIAL.lock().unwrap();
        let (base, subject) = fixture();
        let root = base.join("a");
        let storage = base.join("storage");
        let scope = SyncRootId("test-scope".into());
        let writer = WriterLease::acquire(&root, "test", &subject).unwrap();
        writer.bind(&storage, &scope, false).unwrap();
        let marker = root.join(".drivesync/root-test-scope.json");
        std::fs::remove_file(&marker).unwrap();
        assert!(writer.bind(&storage, &scope, true).is_err());
        assert!(!marker.exists());
        let old_proof = serde_json::to_vec(&writer.identity).unwrap();
        let proof = storage.join("scope-test-scope.json");
        std::fs::write(&proof, &old_proof).unwrap();
        assert!(writer.bind(&storage, &scope, true).is_err());
        assert_eq!(std::fs::read(proof).unwrap(), old_proof);
        assert!(!marker.exists());
        drop(writer);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn only_intact_bindings_of_the_same_folder_prove_a_scope() {
        let _serial = SERIAL.lock().unwrap();
        let (base, subject) = fixture();
        let storage = base.join("storage");
        let root = base.join("a");
        let scope = |name: &str| SyncRootId(name.into());
        let writer = WriterLease::acquire(&root, "test", &subject).unwrap();
        assert!(writer.proven_scopes(&storage).is_empty());
        for name in ["kept", "no-marker", "no-proof"] {
            writer.bind(&storage, &scope(name), false).unwrap();
        }
        std::fs::remove_file(root.join(".drivesync/root-no-marker.json")).unwrap();
        std::fs::remove_file(storage.join("scope-no-proof.json")).unwrap();
        assert_eq!(
            writer.proven_scopes(&storage),
            [scope("kept")].into_iter().collect()
        );
        drop(writer);
        // Copied metadata proves nothing about the folder that received it.
        let copy = base.join("b/.drivesync");
        std::fs::create_dir(&copy).unwrap();
        std::fs::set_permissions(&copy, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        std::fs::copy(
            root.join(".drivesync/root-kept.json"),
            copy.join("root-kept.json"),
        )
        .unwrap();
        let other = WriterLease::acquire(&base.join("b"), "test", &subject).unwrap();
        assert!(other.proven_scopes(&storage).is_empty());
        drop(other);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_folder_that_was_left_keeps_no_trace_and_is_still_recognized() {
        let _serial = SERIAL.lock().unwrap();
        let (base, subject) = fixture();
        let storage = base.join("storage");
        let root = base.join("a");
        let private = root.join(".drivesync");
        let scope = SyncRootId("left".into());
        let writer = WriterLease::acquire(&root, "test", &subject).unwrap();
        writer.bind(&storage, &scope, false).unwrap();
        assert!(release(&root, &storage).is_err(), "a session uses it");
        assert!(private.join("root-left.json").exists());
        drop(writer);
        std::fs::create_dir(private.join("downloads")).unwrap();
        std::fs::write(private.join("downloads/part"), b"incomplete").unwrap();
        release(&root, &storage).unwrap();
        assert!(!private.exists());
        assert!(root.join("child").exists());

        // The same scope, or a new connection, takes the folder back.
        let proven = [scope.clone()].into_iter().collect();
        assert_eq!(proven_scopes_at(&root, &storage).unwrap(), proven);
        let writer = WriterLease::acquire(&root, "test", &subject).unwrap();
        writer.bind(&storage, &scope, true).unwrap();
        writer.bind(&storage, &scope, true).unwrap();
        assert_eq!(writer.proven_scopes(&storage), proven);
        drop(writer);

        // Versions kept by a conflict may be the only copy of what the user wrote.
        std::fs::create_dir_all(private.join("conflicts/one")).unwrap();
        std::fs::write(private.join("conflicts/one/local.bin"), b"mine").unwrap();
        release(&root, &storage).unwrap();
        assert!(!private.join("root-left.json").exists());
        assert_eq!(
            std::fs::read(private.join("conflicts/one/local.bin")).unwrap(),
            b"mine"
        );

        // Another folder in the same place was never synchronized.
        std::fs::rename(&root, base.join("moved")).unwrap();
        std::fs::create_dir(&root).unwrap();
        assert!(proven_scopes_at(&root, &storage).unwrap().is_empty());
        let writer = WriterLease::acquire(&root, "test", &subject).unwrap();
        assert!(writer.bind(&storage, &scope, true).is_err());
        drop(writer);
        std::fs::remove_dir_all(base).unwrap();
    }

    /// Earlier versions left the marker of a disconnected account in the folder.
    #[test]
    fn a_new_connection_takes_out_the_marker_of_a_former_one() {
        let _serial = SERIAL.lock().unwrap();
        let (base, subject) = fixture();
        let (storage, root) = (base.join("storage"), base.join("a"));
        let scope = |name: &str| SyncRootId(name.into());
        let set = |names: &[&str]| -> std::collections::BTreeSet<_> {
            names.iter().map(|name| scope(name)).collect()
        };
        let writer = WriterLease::acquire(&root, "test", &subject).unwrap();
        for name in ["former", "current"] {
            writer.bind(&storage, &scope(name), false).unwrap();
        }
        writer.retire(&storage, &set(&["former"])).unwrap();
        writer.retire(&storage, &set(&["former"])).unwrap();
        assert!(!root.join(".drivesync/root-former.json").exists());
        assert!(root.join(".drivesync/root-current.json").exists());
        writer.bind(&storage, &scope("current"), true).unwrap();
        assert_eq!(writer.proven_scopes(&storage), set(&["former", "current"]));
        drop(writer);
        release(&root, &storage).unwrap();
        assert!(!root.join(".drivesync").exists());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[ignore = "requires DRIVESYNC_TEST_BTRFS_DIRECTORY on a writable Btrfs subvolume"]
    fn btrfs_binding_survives_device_renumbering_and_rejects_replacement() {
        use std::os::unix::fs::PermissionsExt;
        let base =
            std::path::PathBuf::from(std::env::var_os("DRIVESYNC_TEST_BTRFS_DIRECTORY").unwrap());
        let root = base.join("root");
        let storage = base.join("storage");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&storage).unwrap();
        std::fs::set_permissions(&storage, std::fs::Permissions::from_mode(0o700)).unwrap();
        let scope = SyncRootId("reboot-case".into());
        let mut writer = WriterLease::acquire(&root, "test", "btrfs-reboot").unwrap();
        let marker = root.join(".drivesync/root-reboot-case.json");
        writer.bind(&storage, &scope, false).unwrap();
        writer.identity.device_id ^= 2;
        writer.bind(&storage, &scope, true).unwrap();
        drop(writer);

        let replacement = base.join("replacement");
        std::fs::create_dir(&replacement).unwrap();
        let metadata = replacement.join(".drivesync");
        std::fs::create_dir(&metadata).unwrap();
        std::fs::set_permissions(&metadata, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::copy(&marker, metadata.join("root-reboot-case.json")).unwrap();
        let writer = WriterLease::acquire(&replacement, "test", "btrfs-reboot").unwrap();
        assert_eq!(
            writer.bind(&storage, &scope, true).unwrap_err().kind,
            crate::EngineErrorKind::Synchronization(
                SynchronizationErrorKind::LocalRootIdentityChanged
            )
        );
    }
    #[test]
    fn lease_probe() {
        let Ok(path) = std::env::var("DRIVESYNC_LEASE_PROBE_ROOT") else {
            return;
        };
        assert!(WriterLease::acquire(
            Path::new(&path),
            "test",
            &std::env::var("DRIVESYNC_LEASE_SUBJECT").unwrap()
        )
        .is_err());
    }
    #[test]
    #[ignore = "must run in a separate test process: fork can temporarily inherit other parallel account leases until exec"]
    fn another_process_cannot_write_the_same_provider_account_from_a_different_root() {
        let _serial = SERIAL.lock().unwrap();
        let (base, subject) = fixture();
        let lease = WriterLease::acquire(&base.join("a"), "test", &subject).unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "connection::scope::tests::lease_probe",
                "--nocapture",
            ])
            .env("DRIVESYNC_LEASE_PROBE_ROOT", base.join("b"))
            .env("DRIVESYNC_LEASE_SUBJECT", &subject)
            .status()
            .unwrap();
        assert!(result.success());
        drop(lease);
        std::fs::remove_dir_all(base).unwrap();
    }
}
