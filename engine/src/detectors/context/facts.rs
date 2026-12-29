//! Compact facts of the last delivered view, kept so that a later round can tell what changed.
//!
//! A File depends on its own records and observations and on those of the folders that hold it.
//! These digests name them for every record in a few dozen bytes, so that a resting scope keeps
//! neither the records nor the Files, and still a small change does not read them all again.
use super::{capture::identity_key, File};
use crate::{
    detectors::observation::models::{CaptureEntries, ScopeCapture},
    inventory::models::{
        BaselineState, InventorySnapshot, InventoryVersion, OperationState, ProjectionKind,
    },
    models::{Evidence, FileKind, FileState, ItemId, LocalIdentity},
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    hash::{BuildHasher, BuildHasherDefault, Hash},
};

/// 64-bit digest of an identity or a path. Zero is left for an absent value.
pub(crate) fn digest<T: Hash + ?Sized>(value: &T) -> u64 {
    BuildHasherDefault::<std::collections::hash_map::DefaultHasher>::default()
        .hash_one(value)
        .max(1)
}

pub(super) fn identity_digest(identity: &Evidence<LocalIdentity>) -> u64 {
    identity_key(identity).map_or(0, |key| digest(&key))
}

pub(super) fn birth(identity: &Evidence<LocalIdentity>) -> u128 {
    match identity {
        Evidence::Known(identity) => identity.birth_ns.unwrap_or(0),
        _ => 0,
    }
}

/// What other items can read of one record, and what identifies it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Fact {
    pub(super) item: u64,
    pub(super) revision: u64,
    pub(super) remote: u64,
    pub(super) path: u64,
    /// Folder of `path`.
    pub(super) parent: u64,
    pub(super) baseline_path: u64,
    /// Remote folder of the baseline.
    pub(super) baseline_parent: u64,
    pub(super) identity: u64,
    /// Birth of the file, which tells it from a later one with the same inode; 0 when unknown.
    pub(super) birth: u128,
    /// Every other field of the record that decides something about another item.
    pub(super) shape: u64,
    pub(super) directory: bool,
    pub(super) tombstone: bool,
    /// A record the scope leaves out.
    pub(super) ignored: bool,
}

impl Fact {
    pub(super) fn new(record: &InventorySnapshot) -> Self {
        let baseline = &record.baseline;
        let local = baseline.local.as_ref();
        let remote = baseline.remote.as_ref();
        let parents = remote.and_then(|remote| match &remote.parents {
            Evidence::Known(parents) => Some(parents),
            _ => None,
        });
        let unconfirmed = record.pending_operations.iter().any(|operation| {
            matches!(
                operation.state,
                OperationState::Pending
                    | OperationState::Running
                    | OperationState::AppliedUnconfirmed
            )
        });
        let directory = local.is_some_and(|l| l.kind == Evidence::Known(FileKind::Directory))
            || remote.is_some_and(|remote| {
                matches!(&remote.mime_type, Evidence::Known(mime)
                    if crate::providers::kind(mime) == crate::providers::RemoteKind::Directory)
            });
        let tombstone = record.confirmed_trash_tombstone();
        Self {
            item: record.identity.item_id.as_ref().map_or(0, digest),
            revision: record.revision,
            remote: record.identity.remote_id.as_ref().map_or(0, digest),
            path: record.local_path.as_ref().map_or(0, digest),
            parent: record
                .local_path
                .as_ref()
                .and_then(|path| path.parent())
                .map_or(0, digest),
            baseline_path: local.and_then(|l| l.path.as_ref()).map_or(0, digest),
            baseline_parent: parents
                .and_then(|parents| parents.first())
                .map_or(0, digest),
            identity: identity_digest(&record.identity.local_identity),
            birth: birth(&record.identity.local_identity),
            shape: digest(&(
                baseline.state == BaselineState::Synced,
                baseline.projection == Some(ProjectionKind::RemoteOnlyShortcut),
                local.is_some(),
                remote.map(|remote| &remote.id),
                parents,
                (directory && unconfirmed, directory, tombstone),
                local.map(|local| (local.state == FileState::Present, &local.parent)),
                matches!(record.identity.local_identity, Evidence::Known(_)),
            )),
            directory,
            tombstone,
            ignored: false,
        }
    }

    /// A record left out of the scope only keeps its revision.
    pub(super) fn ignored(item: &ItemId, revision: u64) -> Self {
        Self {
            item: digest(item),
            revision,
            remote: 0,
            path: 0,
            parent: 0,
            baseline_path: 0,
            baseline_parent: 0,
            identity: 0,
            birth: 0,
            shape: 0,
            directory: false,
            tombstone: false,
            ignored: true,
        }
    }
}

/// The state one view was assembled from.
#[derive(Clone)]
pub(super) struct Facts {
    pub(super) version: InventoryVersion,
    /// Number of the view; the reader of the rounds names the last one it assessed.
    pub(super) view: u64,
    /// Items whose content had been requested.
    pub(super) requested: BTreeSet<ItemId>,
    /// In item order, as the Inventory lists them.
    pub(super) records: Vec<Fact>,
    /// Paths where Files wait for a remote item that has nothing there yet, by remote item.
    pub(super) destinations: HashMap<u64, u64>,
    /// Items that wait for a name in the service. What decides it can be several items away, so
    /// each round looks at them again.
    pub(super) trading: HashSet<u64>,
}

impl Facts {
    pub(super) fn members(&self, local: &ScopeCapture, remote: &ScopeCapture) -> Members {
        let records = || self.records.iter().filter(|fact| !fact.ignored);
        // A record holds its last path until its file is seen at another one, or its remote
        // item is about to take one. Only a path that no baseline confirmed is left behind.
        let unconfirmed =
            records().any(|fact| fact.path != fact.baseline_path && fact.identity != 0);
        let elsewhere: HashSet<u64> = match &local.entries {
            CaptureEntries::Local(entries) if unconfirmed => entries
                .iter()
                .map(|entry| identity_digest(&entry.identity))
                .collect(),
            _ => HashSet::new(),
        };
        let mut paths: Vec<u64> = records()
            .flat_map(|fact| {
                let moved = fact.path != fact.baseline_path
                    && (elsewhere.contains(&fact.identity)
                        || self.destinations.contains_key(&fact.remote));
                [if moved { 0 } else { fact.path }, fact.baseline_path]
            })
            .chain(self.destinations.values().copied())
            .collect();
        let mut remotes: Vec<u64> = records().map(|fact| fact.remote).collect();
        for capture in [local, remote] {
            match &capture.entries {
                CaptureEntries::Local(entries) => {
                    paths.extend(entries.iter().filter_map(|e| e.path.as_ref()).map(digest));
                }
                CaptureEntries::Remote(entries) => {
                    remotes.extend(
                        entries
                            .iter()
                            .filter_map(|e| e.remote_id.as_ref())
                            .map(digest),
                    );
                }
            }
        }
        Members {
            items: Digests::new(records().map(|fact| fact.item).collect()),
            remotes: Digests::new(remotes),
            paths: Digests::new(paths),
        }
    }
}

/// The items of `files` that wait for a name in the service.
pub(super) fn trading<'a>(files: impl IntoIterator<Item = &'a File>) -> HashSet<u64> {
    files
        .into_iter()
        .filter(|file| file.environment.name_trade.is_some())
        .filter_map(|file| file.identity.item_id.as_ref().map(digest))
        .collect()
}

/// Where each File of `files` that has nothing at its path yet waits for its remote item.
pub(super) fn destinations<'a>(
    files: impl IntoIterator<Item = &'a File>,
    observed: impl Fn(&crate::models::Path) -> bool,
) -> impl Iterator<Item = (u64, u64)> {
    files
        .into_iter()
        .filter_map(move |file| {
            let path = file.local.path.as_ref().filter(|path| !observed(path))?;
            Some((digest(file.identity.remote_id.as_ref()?), digest(path)))
        })
        .collect::<Vec<_>>()
        .into_iter()
}

/// Identities and paths of every item of a view, kept as sorted 64-bit digests so a resting
/// scope holds eight bytes per member instead of a copy of every identity and path. A digest
/// collision can only report an absent value as a member, which keeps a transient wait for one
/// more round; it never retires work early.
#[derive(Default, Debug, PartialEq, Eq)]
pub(crate) struct Members {
    pub(crate) items: Digests,
    pub(crate) remotes: Digests,
    /// Observed paths, and those where a record or a File places its item.
    pub(crate) paths: Digests,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub(crate) struct Digests(Vec<u64>);
impl Digests {
    fn new(mut digests: Vec<u64>) -> Self {
        digests.retain(|digest| *digest != 0);
        digests.sort_unstable();
        digests.dedup();
        digests.shrink_to_fit();
        Self(digests)
    }
    pub(crate) fn contains<T: Hash + ?Sized>(&self, value: &T) -> bool {
        self.0.binary_search(&digest(value)).is_ok()
    }
}
impl<T: Hash> FromIterator<T> for Digests {
    fn from_iter<I: IntoIterator<Item = T>>(values: I) -> Self {
        Self::new(values.into_iter().map(|value| digest(&value)).collect())
    }
}

impl Members {
    /// The members of `files`, with the paths observed by the local capture among them.
    pub(super) fn of(files: &[std::sync::Arc<File>], local: Option<&ScopeCapture>) -> Self {
        let observed = match local.map(|capture| &capture.entries) {
            Some(CaptureEntries::Local(entries)) => entries.as_slice(),
            _ => &[],
        };
        let registered = |file: &File| {
            file.identity
                .item_id
                .as_ref()
                .and_then(|_| file.baseline.local.as_ref()?.path.as_ref())
                .map(digest)
        };
        Self {
            items: files
                .iter()
                .filter_map(|file| file.identity.item_id.as_ref())
                .collect(),
            remotes: files
                .iter()
                .filter_map(|file| file.identity.remote_id.as_ref())
                .collect(),
            paths: Digests::new(
                observed
                    .iter()
                    .filter_map(|entry| entry.path.as_ref())
                    .chain(files.iter().filter_map(|file| file.local.path.as_ref()))
                    .map(digest)
                    .chain(files.iter().filter_map(|file| registered(file)))
                    .collect(),
            ),
        }
    }
}
