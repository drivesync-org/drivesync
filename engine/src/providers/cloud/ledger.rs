//! Increasing revisions for services that only offer opaque tags.
use super::{Item, ItemKind, DOCUMENT, FILE, FOLDER, NOTEBOOK, UNSUPPORTED};
use crate::{
    inventory::models::RemoteState,
    models::{Evidence, FileState, RemoteCapabilities, RemoteId},
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

/// One state of an item and the revision assigned to it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Seen {
    pub item: Item,
    pub version: u64,
}

impl Seen {
    /// The item as provider-neutral evidence. A deleted item keeps its last known metadata.
    pub(crate) fn state(&self, present: bool) -> RemoteState {
        let file = self.item.kind == ItemKind::File;
        let known = |value: bool| Evidence::Known(value);
        RemoteState {
            state: if present {
                FileState::Present
            } else {
                FileState::Absent
            },
            id: Some(self.item.id.clone()),
            name: Evidence::Known(self.item.name.clone()),
            parents: Evidence::Known(self.item.parent.iter().cloned().collect()),
            mime_type: Evidence::Known(
                match self.item.kind {
                    ItemKind::File => FILE,
                    ItemKind::Folder => FOLDER,
                    ItemKind::Document => DOCUMENT,
                    ItemKind::Notebook => NOTEBOOK,
                    ItemKind::Unsupported => UNSUPPORTED,
                }
                .into(),
            ),
            size: match self.item.size {
                _ if !file => Evidence::NotApplicable,
                Some(size) => Evidence::Known(size),
                None => Evidence::NotCollected,
            },
            checksum: match &self.item.digest {
                _ if !file => Evidence::NotApplicable,
                Some(digest) => Evidence::Known(digest.clone()),
                None => Evidence::NotCollected,
            },
            version: Evidence::Known(self.version),
            modified_time: Evidence::NotCollected,
            trashed: Evidence::Known(!present),
            capabilities: Evidence::Known(RemoteCapabilities {
                can_download: known(matches!(self.item.kind, ItemKind::File | ItemKind::Folder)),
                can_modify_content: known(file && !self.item.read_only),
                can_rename: known(!self.item.read_only),
                can_move: known(!self.item.read_only),
                can_trash: known(!self.item.read_only),
            }),
        }
    }
}

/// The states of one account shared by its observers and operators, so both assign the same
/// revision to the same state.
///
/// The revision is the wall-clock time in milliseconds at which a state was first seen,
/// raised when needed to stay above the previous one. A restart that lost the ledger thus
/// still produces later revisions than those stored before it.
///
/// Reads overlap, and an answer can arrive after a newer one. Every reader therefore takes a
/// [`Ticket`] before asking, and a state recorded meanwhile is never replaced by its answer.
#[derive(Default)]
pub(crate) struct Ledger(Mutex<States>);

#[derive(Default)]
struct States {
    clock: u64,
    present: BTreeMap<RemoteId, Entry>,
    deleted: BTreeMap<RemoteId, Entry>,
}

struct Entry {
    seen: Arc<Seen>,
    updated: u64,
}

/// The moment a read started.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Ticket(u64);

/// Another reader recorded a different state after this read started. Read again.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Superseded;

fn next(previous: u64) -> u64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64);
    now.max(previous + 1)
}

/// The deleted state described by what an operation recorded about an item.
fn recorded_deletion(id: &RemoteId, recorded: &RemoteState) -> Option<Seen> {
    if recorded.id.as_ref() != Some(id) {
        return None;
    }
    let (
        Evidence::Known(name),
        Evidence::Known(parents),
        Evidence::Known(mime),
        Evidence::Known(version),
    ) = (
        &recorded.name,
        &recorded.parents,
        &recorded.mime_type,
        &recorded.version,
    )
    else {
        return None;
    };
    Some(Seen {
        item: Item {
            id: id.clone(),
            name: name.clone(),
            parent: parents.first().cloned(),
            kind: match mime.as_str() {
                FOLDER => ItemKind::Folder,
                DOCUMENT => ItemKind::Document,
                NOTEBOOK => ItemKind::Notebook,
                UNSUPPORTED => ItemKind::Unsupported,
                _ => ItemKind::File,
            },
            size: match recorded.size {
                Evidence::Known(size) => Some(size),
                _ => None,
            },
            digest: match &recorded.checksum {
                Evidence::Known(digest) => Some(digest.clone()),
                _ => None,
            },
            tag: String::new(),
            modified: None,
            path: None,
            children: None,
            read_only: false,
        },
        version: if recorded.state == FileState::Absent {
            *version
        } else {
            next(*version)
        },
    })
}

impl States {
    fn put(&mut self, present: bool, seen: Seen) -> Arc<Seen> {
        self.clock += 1;
        let seen = Arc::new(seen);
        let (into, from) = if present {
            (&mut self.present, &mut self.deleted)
        } else {
            (&mut self.deleted, &mut self.present)
        };
        from.remove(&seen.item.id);
        into.insert(
            seen.item.id.clone(),
            Entry {
                seen: seen.clone(),
                updated: self.clock,
            },
        );
        seen
    }
}

impl Ledger {
    pub(crate) fn ticket(&self) -> Ticket {
        Ticket(self.0.lock().unwrap().clock)
    }

    /// Whether the state in a change feed read since `ticket` disagrees with one recorded
    /// after that. The feed identifies the place of an item by parent or by path.
    pub(crate) fn supersedes(&self, item: &Item, ticket: Ticket) -> bool {
        self.0
            .lock()
            .unwrap()
            .present
            .get(&item.id)
            .is_some_and(|entry| {
                let known = &entry.seen.item;
                let expected = Item {
                    parent: item.parent.clone().or_else(|| known.parent.clone()),
                    ..item.clone()
                };
                entry.updated > ticket.0
                    && (!known.same_state(&expected) || known.path != item.path)
            })
    }

    /// Records a state read since `ticket`. `recorded` is what an operation stored about the
    /// item, used when this ledger does not know it.
    pub(crate) fn observe(
        &self,
        item: Item,
        recorded: Option<&RemoteState>,
        ticket: Ticket,
    ) -> Result<Arc<Seen>, Superseded> {
        let mut states = self.0.lock().unwrap();
        if let Some(entry) = states.present.get_mut(&item.id) {
            let version = entry.seen.version;
            if entry.seen.item.same_state(&item) {
                // Only details that are not part of the state may differ.
                if entry.seen.item != item && entry.updated <= ticket.0 {
                    entry.seen = Arc::new(Seen { item, version });
                }
                return Ok(entry.seen.clone());
            }
            if entry.updated > ticket.0 {
                return Err(Superseded);
            }
            let version = next(version);
            return Ok(states.put(true, Seen { item, version }));
        }
        if let Some(entry) = states.deleted.get(&item.id) {
            if entry.updated > ticket.0 {
                return Err(Superseded);
            }
            let version = next(entry.seen.version);
            return Ok(states.put(true, Seen { item, version }));
        }
        let recorded = recorded.filter(|state| state.id.as_ref() == Some(&item.id));
        let version = match recorded.map(|state| (state, &state.version)) {
            Some((recorded, Evidence::Known(version))) => {
                let current = Seen {
                    item: item.clone(),
                    version: *version,
                };
                if crate::conflicts::remote_matches(&current.state(true), recorded) {
                    *version
                } else {
                    next(*version)
                }
            }
            _ => next(0),
        };
        Ok(states.put(true, Seen { item, version }))
    }

    /// Records that the service had no such item since `ticket`. None when nothing was known
    /// about it, not even by the operation that `recorded` it.
    pub(crate) fn remove(
        &self,
        id: &RemoteId,
        recorded: Option<&RemoteState>,
        ticket: Ticket,
    ) -> Result<Option<Arc<Seen>>, Superseded> {
        let mut states = self.0.lock().unwrap();
        if let Some(entry) = states.deleted.get(id) {
            return Ok(Some(entry.seen.clone()));
        }
        let seen = match states.present.get(id) {
            Some(entry) if entry.updated > ticket.0 => return Err(Superseded),
            Some(entry) => Some(Seen {
                version: next(entry.seen.version),
                item: entry.seen.item.clone(),
            }),
            None => recorded.and_then(|recorded| recorded_deletion(id, recorded)),
        };
        Ok(seen.map(|seen| states.put(false, seen)))
    }

    /// The last known state of a deleted item.
    pub(crate) fn deleted(&self, id: &RemoteId) -> Option<Arc<Seen>> {
        self.0
            .lock()
            .unwrap()
            .deleted
            .get(id)
            .map(|entry| entry.seen.clone())
    }

    /// The last known state of an existing item.
    pub(crate) fn present(&self, id: &RemoteId) -> Option<Arc<Seen>> {
        self.0
            .lock()
            .unwrap()
            .present
            .get(id)
            .map(|entry| entry.seen.clone())
    }

    /// Adds deletions that the Engine recorded, keeping anything already known.
    pub(crate) fn recall(&self, deletions: &[RemoteState]) {
        let deleted = deletions
            .iter()
            .filter_map(|state| recorded_deletion(state.id.as_ref()?, state))
            .collect();
        self.restore(Vec::new(), deleted);
    }

    /// Adds states stored by an earlier run, keeping anything already known. Returns the
    /// existing items under the revision this ledger uses for the same state.
    pub(crate) fn restore(&self, present: Vec<Seen>, deleted: Vec<Seen>) -> Vec<Arc<Seen>> {
        let mut states = self.0.lock().unwrap();
        for seen in deleted {
            let id = &seen.item.id;
            if !states.present.contains_key(id) && !states.deleted.contains_key(id) {
                states.put(false, seen);
            }
        }
        present
            .into_iter()
            .map(|seen| {
                let id = &seen.item.id;
                match states.present.get(id) {
                    Some(entry) if entry.seen.item.same_state(&seen.item) => entry.seen.clone(),
                    Some(_) => Arc::new(seen),
                    None if states.deleted.contains_key(id) => Arc::new(seen),
                    None => states.put(true, seen),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(tag: &str, name: &str) -> Item {
        Item {
            id: RemoteId("item".into()),
            name: name.into(),
            parent: Some(RemoteId("root".into())),
            kind: ItemKind::File,
            size: Some(1),
            digest: None,
            tag: tag.into(),
            modified: None,
            path: None,
            children: None,
            read_only: false,
        }
    }

    fn see(ledger: &Ledger, item: Item) -> Arc<Seen> {
        ledger.observe(item, None, ledger.ticket()).unwrap()
    }

    #[test]
    fn a_state_keeps_its_revision_and_every_change_raises_it() {
        let ledger = Ledger::default();
        let first = see(&ledger, file("a", "name")).version;
        assert_eq!(see(&ledger, file("a", "name")).version, first);
        let renamed = see(&ledger, file("a", "other")).version;
        assert!(renamed > first);
        let edited = see(&ledger, file("b", "other")).version;
        assert!(edited > renamed);
    }

    #[test]
    fn a_late_answer_never_replaces_a_newer_state() {
        let ledger = Ledger::default();
        let id = RemoteId("item".into());
        see(&ledger, file("a", "name"));
        let early = ledger.ticket();
        let renamed = see(&ledger, file("b", "renamed"));
        assert!(ledger.supersedes(&file("a", "name"), early));
        assert_eq!(
            ledger.observe(file("a", "name"), None, early),
            Err(Superseded)
        );
        assert_eq!(ledger.remove(&id, None, early), Err(Superseded));
        assert_eq!(ledger.present(&id).unwrap().version, renamed.version);
        assert!(!ledger.supersedes(&file("b", "renamed"), early));

        ledger.remove(&id, None, ledger.ticket()).unwrap();
        assert_eq!(
            ledger.observe(file("b", "renamed"), None, early),
            Err(Superseded)
        );
    }

    #[test]
    fn deletion_and_return_keep_the_last_metadata_and_raise_the_revision() {
        let ledger = Ledger::default();
        let id = RemoteId("item".into());
        let remove = || ledger.remove(&id, None, ledger.ticket()).unwrap();
        assert!(remove().is_none());
        let seen = see(&ledger, file("a", "name"));
        let gone = remove().unwrap();
        assert_eq!(gone.item, seen.item);
        assert!(gone.version > seen.version);
        assert_eq!(remove().unwrap().version, gone.version);
        assert_eq!(gone.state(false).trashed, Evidence::Known(true));
        assert!(see(&ledger, file("a", "name")).version > gone.version);
        assert!(ledger.deleted(&id).is_none());
    }

    #[test]
    fn a_lost_ledger_recognizes_the_recorded_state() {
        let recorded = see(&Ledger::default(), file("a", "name")).state(true);
        let again = |item| {
            Ledger::default()
                .observe(item, Some(&recorded), Ticket::default())
                .unwrap()
        };
        assert_eq!(
            Evidence::Known(again(file("a", "name")).version),
            recorded.version
        );
        let changed = again(file("a", "other")).version;
        assert!(matches!(recorded.version, Evidence::Known(old) if changed > old));

        let id = RemoteId("item".into());
        let gone = Ledger::default()
            .remove(&id, Some(&recorded), Ticket::default())
            .unwrap()
            .unwrap();
        assert!(matches!(recorded.version, Evidence::Known(old) if gone.version > old));
        let same = Ledger::default()
            .remove(&id, Some(&gone.state(false)), Ticket::default())
            .unwrap()
            .unwrap();
        assert_eq!(same.version, gone.version);
    }

    #[test]
    fn a_folder_does_not_change_with_its_children() {
        let folder = |tag: &str| Item {
            kind: ItemKind::Folder,
            size: None,
            ..file(tag, "folder")
        };
        let ledger = Ledger::default();
        let first = see(&ledger, folder("a"));
        let second = see(&ledger, folder("b"));
        assert_eq!(first.version, second.version);
        assert_eq!(second.item.tag, "b");
    }
}
