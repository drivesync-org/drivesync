//! Identity lookups over Inventory records that were already read.
use super::capture::{identity_key, IdentityKey};
use crate::{
    detectors::observation::{LocalObservation, RemoteObservation},
    inventory::models::{InventoryLookupStatus, InventorySnapshot},
    models::{Evidence, LocalIdentity, Path, RemoteId},
};
use std::collections::HashMap;

/// Positions of the records under each identity key they can be found by. A lookup answers as
/// the indexed query of the Inventory does for the same keys, without one query per item.
pub(super) struct Records<'a> {
    records: &'a [InventorySnapshot],
    remotes: HashMap<&'a RemoteId, Vec<usize>>,
    identities: HashMap<IdentityKey, Vec<usize>>,
    paths: HashMap<&'a Path, Vec<usize>>,
}

impl<'a> Records<'a> {
    pub(super) fn new(records: &'a [InventorySnapshot]) -> Self {
        let mut index = Self {
            records,
            remotes: HashMap::with_capacity(records.len()),
            identities: HashMap::with_capacity(records.len()),
            paths: HashMap::with_capacity(records.len()),
        };
        for (position, record) in records.iter().enumerate() {
            if let Some(id) = &record.identity.remote_id {
                index.remotes.entry(id).or_default().push(position);
            }
            if let Some(key) = identity_key(&record.identity.local_identity) {
                index.identities.entry(key).or_default().push(position);
            }
            // An item deleted on both sides keeps its last path without holding it.
            let path = record.local_path.as_ref();
            if let Some(path) = path.filter(|_| !record.confirmed_trash_tombstone()) {
                index.paths.entry(path).or_default().push(position);
            }
        }
        index
    }

    pub(super) fn remote(&self, entry: &RemoteObservation) -> Found<'a> {
        let Some(id) = &entry.remote_id else {
            return Found::none(InventoryLookupStatus::Error);
        };
        self.one([self.remotes.get(id).map_or(&[][..], Vec::as_slice)])
    }

    /// The incarnation and the path must name the same record. A recycled inode with another
    /// known birth time is not a candidate. Of several records with the incarnation, `holder` is
    /// the one it stands for. None is when the inode was `reused` by a later file. A record that
    /// `left` the path no longer claims what is there now, if that has a record of its own.
    pub(super) fn local(
        &self,
        entry: &LocalObservation,
        holder: Option<&InventorySnapshot>,
        reused: bool,
        left: impl Fn(&InventorySnapshot) -> bool,
    ) -> Found<'a> {
        let at_path = entry
            .path
            .as_ref()
            .map(|path| self.paths.get(path).map_or(&[][..], Vec::as_slice));
        match (&entry.identity, at_path) {
            (Evidence::Known(identity), at_path) => {
                let mut same: Vec<usize> = identity_key(&entry.identity)
                    .and_then(|key| self.identities.get(&key))
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|position| !reused && self.same_incarnation(*position, identity))
                    .collect();
                if let Some(holder) = holder.filter(|_| same.len() > 1) {
                    same.retain(|position| {
                        self.records[*position].identity.item_id == holder.identity.item_id
                    });
                }
                match at_path {
                    Some(&[there])
                        if matches!(same[..], [own] if own != there)
                            && left(&self.records[there]) =>
                    {
                        self.one([&same[..]])
                    }
                    Some(at_path) => self.one([&same[..], at_path]),
                    None => self.one([&same[..]]),
                }
            }
            (_, Some(at_path)) => self.one([at_path]),
            (_, None) => Found::none(InventoryLookupStatus::Error),
        }
    }

    fn same_incarnation(&self, position: usize, identity: &LocalIdentity) -> bool {
        !matches!(&self.records[position].identity.local_identity, Evidence::Known(old)
            if old.birth_ns.is_some() && identity.birth_ns.is_some()
                && old.birth_ns != identity.birth_ns)
    }

    /// The only record every key names, if any key names one.
    fn one<const N: usize>(&self, keys: [&[usize]; N]) -> Found<'a> {
        let Some(first) = keys.iter().find_map(|found| found.first().copied()) else {
            return Found::none(InventoryLookupStatus::NotFound);
        };
        if keys.iter().all(|found| **found == [first]) {
            Found {
                status: InventoryLookupStatus::Found,
                record: Some(&self.records[first]),
            }
        } else {
            Found::none(InventoryLookupStatus::Ambiguous)
        }
    }
}

pub(super) struct Found<'a> {
    pub(super) status: InventoryLookupStatus,
    pub(super) record: Option<&'a InventorySnapshot>,
}
impl Found<'_> {
    fn none(status: InventoryLookupStatus) -> Self {
        Self {
            status,
            record: None,
        }
    }
}
