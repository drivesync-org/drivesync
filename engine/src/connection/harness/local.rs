//! Real-filesystem helpers for the local side of a scenario.
use super::drive::{sha256_hex, Entry};
use std::{
    collections::HashMap,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
};

/// Content digests keyed by path, size, mtime, inode, ctime and device; unchanged files hash once.
type DigestCache = HashMap<(PathBuf, u64, i64, u64, i64, u64), String>;

/// A synchronized local root inside the harness' private temporary directory.
#[derive(Clone)]
pub(crate) struct Local {
    pub root: PathBuf,
    /// How the Engine digests the files of this account.
    strategy: crate::providers::ContentStrategy,
    digests: std::sync::Arc<std::sync::Mutex<DigestCache>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileStamp {
    size: u64,
    modified_ns: i128,
    changed_ns: i128,
}
fn stamp(metadata: &std::fs::Metadata) -> FileStamp {
    FileStamp {
        size: metadata.len(),
        modified_ns: i128::from(metadata.mtime()) * 1_000_000_000
            + i128::from(metadata.mtime_nsec()),
        changed_ns: i128::from(metadata.ctime()) * 1_000_000_000
            + i128::from(metadata.ctime_nsec()),
    }
}
pub(crate) struct LocalObservation {
    pub tree: Vec<Entry>,
    pub identities: std::collections::BTreeMap<String, crate::models::LocalIdentity>,
    pub stamps: std::collections::BTreeMap<String, FileStamp>,
}

/// A private filesystem entry observed with the metadata needed to classify recovery staging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PrivateEntry {
    pub path: PathBuf,
    pub directory: bool,
    pub size: Option<u64>,
    pub identity: crate::models::LocalIdentity,
    pub checksum: Option<crate::models::Checksum>,
}

/// Entries the Engine creates for its own bookkeeping; they are not user content.
fn private(name: &std::ffi::OsStr) -> bool {
    let bytes = name.as_bytes();
    bytes == b".drivesync" || bytes.starts_with(b".drivesync-")
}

impl Local {
    pub fn new(root: PathBuf, strategy: crate::providers::ContentStrategy) -> Self {
        Self {
            root,
            strategy,
            digests: Default::default(),
        }
    }
    pub fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }
    pub fn mkdir(&self, rel: &str) {
        std::fs::create_dir_all(self.path(rel)).unwrap();
    }
    pub fn write(&self, rel: &str, bytes: &[u8]) {
        let path = self.path(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    /// Writes through a sibling temporary name and an atomic rename, as most editors do.
    pub fn write_atomic(&self, rel: &str, bytes: &[u8]) {
        let path = self.path(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let temporary = path.with_extension("harness-tmp");
        std::fs::write(&temporary, bytes).unwrap();
        std::fs::rename(temporary, path).unwrap();
    }
    pub fn append(&self, rel: &str, bytes: &[u8]) {
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .open(self.path(rel))
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }
    /// Creates a symbolic link to `target`, which does not have to exist.
    pub fn link(&self, target: &str, rel: &str) {
        let path = self.path(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, path).unwrap();
    }
    pub fn rename(&self, from: &str, to: &str) {
        let target = self.path(to);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::rename(self.path(from), target).unwrap();
    }
    /// Simulates an external permanent removal; the Engine must propagate scope absence using provider trash.
    pub fn remove(&self, rel: &str) {
        let path = self.path(rel);
        if path.is_dir() {
            std::fs::remove_dir_all(path).unwrap();
        } else {
            std::fs::remove_file(path).unwrap();
        }
    }
    /// Moves an entry to the freedesktop trash as a file manager would: same inode, with a
    /// `.trashinfo` recording the original path. Its destination is irrelevant to the Engine’s local-absence decision.
    pub fn trash(&self, rel: &str) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let trash = super::trash_files().parent().unwrap().to_path_buf();
        // The Engine accepts only owner-private trash directories, as a desktop creates them.
        use std::os::unix::fs::DirBuilderExt;
        for dir in [trash.clone(), trash.join("files"), trash.join("info")] {
            std::fs::DirBuilder::new()
                .mode(0o700)
                .recursive(true)
                .create(dir)
                .unwrap();
        }
        let name = format!(
            "{}.{}",
            Path::new(rel).file_name().unwrap().to_string_lossy(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let original = self.path(rel);
        let encoded: String = original
            .as_os_str()
            .as_bytes()
            .iter()
            .map(|b| {
                if b.is_ascii_alphanumeric() || b"/-_.~".contains(b) {
                    (*b as char).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect();
        std::fs::write(
            trash.join("info").join(format!("{name}.trashinfo")),
            format!("[Trash Info]\nPath={encoded}\nDeletionDate=2026-01-01T00:00:00\n"),
        )
        .unwrap();
        let trashed = trash.join("files").join(name);
        match std::fs::rename(&original, &trashed) {
            // The document portal is another mount than the trash.
            Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => {
                let moved = std::process::Command::new("mv")
                    .args([original, trashed])
                    .status();
                assert!(moved.unwrap().success());
            }
            result => result.unwrap(),
        }
    }
    pub fn read(&self, rel: &str) -> Vec<u8> {
        std::fs::read(self.path(rel)).unwrap()
    }
    pub fn exists(&self, rel: &str) -> bool {
        match self.path(rel).symlink_metadata() {
            Ok(_) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => panic!("cannot observe local existence for {rel}: {error}"),
        }
    }
    /// Inode of an existing entry, to prove that a rename or move preserved identity.
    pub fn inode(&self, rel: &str) -> u64 {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(self.path(rel)).unwrap().ino()
    }
    /// User-visible tree rendered like the remote one; Engine bookkeeping is excluded.
    pub fn tree(&self) -> Vec<Entry> {
        self.observation().expect("read complete local tree").tree
    }
    pub fn observation(&self) -> std::io::Result<LocalObservation> {
        let mut observed = LocalObservation {
            tree: Vec::new(),
            identities: std::collections::BTreeMap::new(),
            stamps: std::collections::BTreeMap::new(),
        };
        walk(self, &self.root, "", &mut observed)?;
        observed.tree.sort();
        Ok(observed)
    }
    /// Complete private-artifact evidence; unavailable reads cannot prove absence.
    pub fn try_private_entries(&self) -> std::io::Result<Vec<PrivateEntry>> {
        let mut entries = Vec::new();
        collect_private(self, &self.root, &mut entries)?;
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(entries)
    }
}

fn collect_private(
    local: &Local,
    directory: &Path,
    out: &mut Vec<PrivateEntry>,
) -> std::io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let path = entry.path();
        let relative = path
            .strip_prefix(&local.root)
            .unwrap_or(&path)
            .to_path_buf();
        if private(&entry.file_name()) {
            let metadata = std::fs::symlink_metadata(&path)?;
            let checksum = if file_type.is_file()
                && !file_type.is_symlink()
                && local.strategy != crate::providers::ContentStrategy::Sha256
            {
                Some(local.strategy.digest(&std::fs::read(&path)?))
            } else if file_type.is_file() && !file_type.is_symlink() {
                let key = (
                    path.clone(),
                    metadata.len(),
                    metadata.mtime_nsec() + metadata.mtime() * 1_000_000_000,
                    metadata.ino(),
                    metadata.ctime_nsec() + metadata.ctime() * 1_000_000_000,
                    metadata.dev(),
                );
                let cached = local.digests.lock().unwrap().get(&key).cloned();
                let value = if let Some(cached) = cached {
                    cached
                } else {
                    let digest = sha256_hex(&std::fs::read(&path)?);
                    local.digests.lock().unwrap().insert(key, digest.clone());
                    digest
                };
                Some(crate::models::Checksum {
                    algorithm: "sha256".into(),
                    value,
                })
            } else {
                None
            };
            out.push(PrivateEntry {
                path: relative,
                directory: file_type.is_dir(),
                size: file_type.is_file().then_some(metadata.len()),
                identity: crate::models::LocalIdentity {
                    device_id: metadata.dev(),
                    inode: metadata.ino(),
                    mount_id: None,
                    birth_ns: crate::models::birth_ns(&metadata),
                },
                checksum,
            });
            // `.drivesync` is an internal database tree. A transfer directory, if present,
            // remains visible as one private artifact and is not traversed as user content.
            continue;
        }
        if file_type.is_dir() {
            collect_private(local, &path, out)?;
        }
    }
    Ok(())
}

fn walk(
    local: &Local,
    directory: &Path,
    prefix: &str,
    observed: &mut LocalObservation,
) -> std::io::Result<()> {
    observed.stamps.insert(
        prefix.to_owned(),
        stamp(&std::fs::symlink_metadata(directory)?),
    );
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        if private(&entry.file_name()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let kind = entry.file_type()?;
        let metadata = entry.metadata()?;
        observed.stamps.insert(path.clone(), stamp(&metadata));
        observed.identities.insert(
            path.clone(),
            crate::models::LocalIdentity {
                device_id: metadata.dev(),
                inode: metadata.ino(),
                mount_id: None,
                birth_ns: crate::models::birth_ns(&metadata),
            },
        );
        if kind.is_dir() {
            observed.tree.push(Entry {
                path: path.clone(),
                directory: true,
                sha256: None,
                size: None,
            });
            walk(local, &entry.path(), &path, observed)?;
        } else if kind.is_file() {
            let meta = metadata;
            let key = (
                entry.path(),
                meta.len(),
                meta.mtime_nsec() + meta.mtime() * 1_000_000_000,
                meta.ino(),
                meta.ctime_nsec() + meta.ctime() * 1_000_000_000,
                meta.dev(),
            );
            let cached = local.digests.lock().unwrap().get(&key).cloned();
            let sha = if let Some(cached) = cached {
                cached
            } else {
                let digest = sha256_hex(&std::fs::read(entry.path())?);
                local.digests.lock().unwrap().insert(key, digest.clone());
                digest
            };
            observed.tree.push(Entry {
                path,
                directory: false,
                sha256: Some(sha),
                size: Some(meta.len()),
            });
        }
    }
    Ok(())
}
