//! Hidden folders that a session leaves out of synchronization.
//!
//! A folder whose name starts with a dot is left out of the readings of the computer, of the
//! readings of the service and of the records of the scope, always by the same answer. If only one
//! of them left it out, a folder that both sides hold would look deleted on the other.
//!
//! The answer comes from the records. What was recorded inside a hidden folder when the session
//! started is left out until the session ends, and so is a hidden folder without a record. A
//! folder that was synchronized under another name keeps synchronizing until the session ends, so
//! that hiding it reaches the other side as a rename and not as a deletion.
//!
//! Nothing is removed: the records stay, and resume when hidden folders are synchronized again.
use crate::{
    detectors::observation::{LocalObservation, RemoteObservation},
    inventory::{
        models::{
            InventoryLookup, InventoryLookupStatus, InventoryScopeQuery, InventorySnapshot,
            OperationAction, OperationState,
        },
        Inventory,
    },
    models::{Evidence, FileKind, FileState, ItemId, LocalIdentity, Path, RemoteId},
    providers::{kind, RemoteKind},
};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    sync::{Arc, Mutex, RwLock},
};

/// The records could not be read, so nothing may be concluded about a hidden folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unavailable;

/// Whether a folder with this name is hidden.
pub(crate) fn hidden_name(name: &OsStr) -> bool {
    name.as_bytes().starts_with(b".")
}

pub(crate) struct HiddenFolders {
    inventory: Inventory,
    scope: InventoryScopeQuery,
    recorded: RwLock<Recorded>,
    /// Remote items inside hidden folders that are known to have no record.
    unrecorded: Mutex<HashSet<RemoteId>>,
}

/// The records that are left out, by every key that may name one of them.
#[derive(Default)]
struct Recorded {
    items: HashMap<ItemId, Keys>,
    identities: HashMap<LocalIdentity, ItemId>,
    remotes: HashMap<RemoteId, ItemId>,
    paths: HashMap<Path, ItemId>,
}

struct Keys {
    identity: Option<LocalIdentity>,
    remote: Option<RemoteId>,
    path: Option<Path>,
}

impl Keys {
    fn of(record: &InventorySnapshot) -> Self {
        Self {
            identity: match &record.identity.local_identity {
                Evidence::Known(identity) => Some(identity.clone()),
                _ => None,
            },
            remote: record.identity.remote_id.clone(),
            path: record.local_path.clone(),
        }
    }
}

impl Recorded {
    fn insert(&mut self, item: ItemId, keys: Keys) {
        if let Some(identity) = &keys.identity {
            self.identities.insert(identity.clone(), item.clone());
        }
        if let Some(remote) = &keys.remote {
            self.remotes.insert(remote.clone(), item.clone());
        }
        if let Some(path) = &keys.path {
            self.paths.insert(path.clone(), item.clone());
        }
        self.items.insert(item, keys);
    }

    fn remove(&mut self, item: &ItemId) {
        let Some(keys) = self.items.remove(item) else {
            return;
        };
        if let Some(identity) = &keys.identity {
            self.identities.remove(identity);
        }
        if let Some(remote) = &keys.remote {
            self.remotes.remove(remote);
        }
        if let Some(path) = &keys.path {
            self.paths.remove(path);
        }
    }
}

fn directory(record: &InventorySnapshot) -> bool {
    let baseline = &record.baseline;
    baseline
        .local
        .as_ref()
        .is_some_and(|local| local.kind == Evidence::Known(FileKind::Directory))
        || baseline.remote.as_ref().is_some_and(|remote| {
            matches!(&remote.mime_type, Evidence::Known(mime) if kind(mime) == RemoteKind::Directory)
        })
        || record.pending_operations.iter().any(|operation| {
            matches!(
                operation.action,
                OperationAction::CreateLocalDirectory | OperationAction::CreateRemoteDirectory
            )
        })
}

/// The outermost hidden folder that `record` is, or is inside of.
fn hidden_folder(record: &InventorySnapshot) -> Option<Path> {
    let path = record.local_path.as_ref()?;
    let folders = path.components().count() - usize::from(!directory(record));
    let first = path
        .components()
        .take(folders)
        .position(|part| hidden_name(part.as_os_str()))?;
    Some(path.components().take(first + 1).collect())
}

/// An interrupted effect that may keep the only copy of some content outside its place. Only the
/// recovery of its record brings that content back.
fn displaces_content(record: &InventorySnapshot) -> bool {
    record.pending_operations.iter().any(|operation| {
        matches!(
            operation.state,
            OperationState::Pending | OperationState::Running | OperationState::AppliedUnconfirmed
        ) && matches!(
            operation.action,
            OperationAction::UpdateLocalContent | OperationAction::Materialize
        )
    })
}

fn is_folder(entry: &RemoteObservation) -> bool {
    matches!(&entry.mime_type, Evidence::Known(mime) if kind(mime) == RemoteKind::Directory)
}

fn parent(entry: &RemoteObservation) -> Option<&RemoteId> {
    match &entry.parents {
        Evidence::Known(parents) => parents.first(),
        _ => None,
    }
}

/// An item that is in the service, but no longer among the synchronized ones.
fn outside(entry: &RemoteObservation) -> RemoteObservation {
    RemoteObservation {
        scope: entry.scope.clone(),
        state: FileState::OutsideScope,
        remote_id: entry.remote_id.clone(),
        name: Evidence::NotCollected,
        parents: Evidence::NotCollected,
        mime_type: Evidence::NotCollected,
        size: Evidence::NotCollected,
        checksum: Evidence::NotCollected,
        version: Evidence::NotCollected,
        modified_time: Evidence::NotCollected,
        trashed: Evidence::NotCollected,
        capabilities: Evidence::Unavailable,
        observed_at: entry.observed_at,
        coverage: entry.coverage,
    }
}

impl HiddenFolders {
    /// Decides which records the session leaves out. A hidden folder with an interrupted
    /// replacement stays in until a later session, so that its recovery can finish.
    pub(crate) fn open(
        inventory: Inventory,
        scope: InventoryScopeQuery,
    ) -> Result<Self, Unavailable> {
        let mut inside: HashMap<Path, Vec<(ItemId, Keys, bool)>> = HashMap::new();
        let mut unfinished = HashSet::new();
        inventory
            .visit_with_context(scope.clone(), None, |record| {
                let Some(folder) = hidden_folder(&record) else {
                    return;
                };
                if displaces_content(&record) {
                    unfinished.insert(folder.clone());
                }
                if let Some(item) = record.identity.item_id.clone() {
                    let entry = (item, Keys::of(&record), directory(&record));
                    inside.entry(folder).or_default().push(entry);
                }
            })
            .map_err(|_| Unavailable)?;
        inside.retain(|folder, _| !unfinished.contains(folder));
        let mut recorded = Recorded::default();
        let mut folders = HashSet::new();
        for (item, keys, directory) in inside.into_values().flatten() {
            folders.extend(keys.remote.clone().filter(|_| directory));
            recorded.insert(item, keys);
        }
        if !folders.is_empty() {
            // The session may have ended after a folder was hidden and before each record inside
            // it followed. Those still have the former path.
            let mut others: HashMap<RemoteId, Vec<(ItemId, Keys)>> = HashMap::new();
            inventory
                .visit_with_context(scope.clone(), None, |record| {
                    let parent =
                        record
                            .baseline
                            .remote
                            .as_ref()
                            .and_then(|remote| match &remote.parents {
                                Evidence::Known(parents) => parents.first().cloned(),
                                _ => None,
                            });
                    if let (Some(parent), Some(item)) = (parent, record.identity.item_id.clone()) {
                        if !recorded.items.contains_key(&item) && !displaces_content(&record) {
                            let entry = (item, Keys::of(&record));
                            others.entry(parent).or_default().push(entry);
                        }
                    }
                })
                .map_err(|_| Unavailable)?;
            let mut pending: Vec<_> = folders.into_iter().collect();
            while let Some(folder) = pending.pop() {
                for (item, keys) in others.remove(&folder).into_iter().flatten() {
                    pending.extend(keys.remote.clone());
                    recorded.insert(item, keys);
                }
            }
        }
        Ok(Self {
            inventory,
            scope,
            recorded: RwLock::new(recorded),
            unrecorded: Mutex::default(),
        })
    }

    /// Whether this record is left out.
    pub(crate) fn leaves_out(&self, item: &ItemId) -> bool {
        self.recorded.read().unwrap().items.contains_key(item)
    }

    pub(crate) fn leaves_out_record(&self, record: &InventorySnapshot) -> bool {
        let item = record.identity.item_id.as_ref();
        item.is_some_and(|item| self.leaves_out(item))
    }

    /// Whether the session leaves out the folder with this name and identity on the computer.
    pub(crate) fn leaves_out_directory(
        &self,
        name: &OsStr,
        identity: &LocalIdentity,
    ) -> Result<bool, Unavailable> {
        if !hidden_name(name) {
            return Ok(false);
        }
        if self
            .recorded
            .read()
            .unwrap()
            .identities
            .contains_key(identity)
        {
            return Ok(true);
        }
        Ok(!self.synchronized(None, Evidence::Known(identity.clone()))?)
    }

    /// Whether a record that is not left out, and not only of a past deletion, has these keys.
    fn synchronized(
        &self,
        remote_id: Option<&RemoteId>,
        local_identity: Evidence<LocalIdentity>,
    ) -> Result<bool, Unavailable> {
        let found = self.inventory.lookup_unrecorded(InventoryLookup {
            account_id: self.scope.account_id.clone(),
            sync_root_id: self.scope.sync_root_id.clone(),
            item_id: None,
            remote_id: remote_id.cloned(),
            local_identity,
            local_path: None,
        });
        match (found.status, found.snapshot) {
            (InventoryLookupStatus::Found, Some(record)) => {
                Ok(!record.confirmed_trash_tombstone() && !self.leaves_out_record(&record))
            }
            (InventoryLookupStatus::NotFound, _) => Ok(false),
            (InventoryLookupStatus::Ambiguous, _) => Ok(true),
            _ => Err(Unavailable),
        }
    }

    /// Takes what the session leaves out from a complete reading of the service. A synchronized
    /// item that was moved into a hidden folder is reported as being outside.
    pub(crate) fn filter_remote(
        &self,
        entries: &mut Vec<Arc<RemoteObservation>>,
    ) -> Result<(), Unavailable> {
        let mut hidden = HashSet::new();
        for entry in entries.iter().filter(|entry| is_folder(entry)) {
            let (Some(id), Evidence::Known(name)) = (&entry.remote_id, &entry.name) else {
                continue;
            };
            if hidden_name(name.as_ref())
                && (self.recorded.read().unwrap().remotes.contains_key(id)
                    || !self.synchronized(Some(id), Evidence::NotCollected)?)
            {
                hidden.insert(id.clone());
            }
        }
        if hidden.is_empty() && self.recorded.read().unwrap().items.is_empty() {
            return Ok(());
        }
        let folders: HashMap<_, _> = entries
            .iter()
            .filter(|entry| is_folder(entry))
            .filter_map(|entry| Some((entry.remote_id.clone()?, parent(entry).cloned())))
            .collect();
        let mut known: HashMap<RemoteId, bool> =
            hidden.into_iter().map(|folder| (folder, true)).collect();
        let mut inside = |folder: Option<&RemoteId>| {
            let mut above = Vec::new();
            let mut next = folder;
            let answer = loop {
                let Some(folder) = next else { break false };
                if let Some(answer) = known.get(folder) {
                    break *answer;
                }
                // Also ends the walk if the folders ever form a cycle.
                known.insert(folder.clone(), false);
                above.push(folder.clone());
                next = folders.get(folder).and_then(Option::as_ref);
            };
            known.extend(above.into_iter().map(|folder| (folder, answer)));
            answer
        };
        let mut unrecorded = self.unrecorded.lock().unwrap();
        let mut returned = Vec::new();
        let mut kept = Vec::with_capacity(entries.len());
        for entry in entries.iter() {
            let Some(id) = &entry.remote_id else {
                kept.push(entry.clone());
                continue;
            };
            let left_out = if is_folder(entry) {
                inside(Some(id))
            } else {
                inside(parent(entry))
            };
            let recorded = self.recorded.read().unwrap().remotes.get(id).cloned();
            match (left_out, recorded) {
                (true, Some(_)) => {}
                (true, None) => {
                    if unrecorded.contains(id) {
                        continue;
                    }
                    if self.synchronized(Some(id), Evidence::NotCollected)? {
                        kept.push(Arc::new(outside(entry)));
                    } else {
                        unrecorded.insert(id.clone());
                    }
                }
                (false, recorded) => {
                    if !unrecorded.is_empty() {
                        unrecorded.remove(id);
                    }
                    match recorded {
                        // What happened to it since is told when it is synchronized again.
                        Some(_) if entry.state != FileState::Present => {}
                        recorded => {
                            returned.extend(recorded);
                            kept.push(entry.clone());
                        }
                    }
                }
            }
        }
        self.forget(returned)?;
        *entries = kept;
        Ok(())
    }

    /// Prepares the records for a complete reading of the computer, from which the scanner
    /// already left out what this session leaves out.
    pub(crate) fn admit_local(&self, entries: &[Arc<LocalObservation>]) -> Result<(), Unavailable> {
        let returned: Vec<_> = {
            let recorded = self.recorded.read().unwrap();
            if recorded.items.is_empty() {
                return Ok(());
            }
            let identity = |entry: &LocalObservation| match &entry.identity {
                Evidence::Known(identity) => recorded.identities.get(identity).cloned(),
                _ => None,
            };
            let at = |entry: &LocalObservation| {
                let path = entry.path.as_ref()?;
                recorded.paths.get(path).cloned()
            };
            entries
                .iter()
                .flat_map(|entry| [identity(entry), at(entry)])
                .flatten()
                .collect()
        };
        self.forget(returned)
    }

    /// Ends the records of items that are now outside every hidden folder on one side. They are
    /// new there: the other side keeps its copy where it is, and nothing is taken for deleted.
    fn forget(&self, items: Vec<ItemId>) -> Result<(), Unavailable> {
        let items: HashSet<_> = items.into_iter().collect();
        if items.is_empty() {
            return Ok(());
        }
        let revisions: Vec<_> = self
            .inventory
            .records(&self.scope, items.iter().cloned())
            .map_err(|_| Unavailable)?
            .into_iter()
            .filter_map(|record| Some((record.identity.item_id?, record.revision)))
            .collect();
        self.inventory
            .forget(&self.scope, &revisions)
            .map_err(|_| Unavailable)?;
        let mut recorded = self.recorded.write().unwrap();
        for item in &items {
            recorded.remove(item);
        }
        Ok(())
    }
}

/// Sessions are compared by what was asked of them, and this only follows from it.
impl PartialEq for HiddenFolders {
    fn eq(&self, other: &Self) -> bool {
        self.scope.account_id == other.scope.account_id
            && self.scope.sync_root_id == other.scope.sync_root_id
    }
}
impl Eq for HiddenFolders {}
impl std::fmt::Debug for HiddenFolders {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let items = self.recorded.read().unwrap().items.len();
        formatter
            .debug_struct("HiddenFolders")
            .field("items", &items)
            .finish()
    }
}
