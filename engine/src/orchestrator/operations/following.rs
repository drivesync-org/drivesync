//! Records follow the files of items that traded their places.
//!
//! A record keeps the last path of its item until the item is confirmed somewhere else, and two
//! records never have the same path. Items that got each other's place would then wait for each
//! other. Once a complete reading shows where all of their files are, the records move together.
use super::*;
use crate::{detectors::File, models::Path};
use std::collections::{HashMap, HashSet};

impl PersistingOperator {
    pub(super) fn follow_traded_files(&self, file: &File) -> Result<(), OperatorError> {
        use crate::detectors::{verify_local_scope, LocalVerification};
        let item = (file.identity.item_id.as_ref()).ok_or_else(filesystem::stale)?;
        let scope = crate::inventory::models::InventoryScopeQuery {
            account_id: self.config.account_id.clone(),
            sync_root_id: self.config.sync_root_id.clone(),
        };
        if file.identity.account_id != scope.account_id
            || file.identity.sync_root_id != scope.sync_root_id
        {
            return Err(filesystem::stale());
        }
        let records = self
            .inventory
            .enumerate(scope.clone())
            .map_err(|_| filesystem::stale())?;
        // The records of a whole trade move at once, so the other items may find theirs moved.
        let own = (records.iter()).find(|record| record.identity.item_id.as_ref() == Some(item));
        if own.map(|own| own.revision) != file.inventory_revision {
            return Ok(());
        }
        let entries = verify_local_scope(
            self.config.local_root.clone(),
            self.config.sync_root_id.clone(),
            &self.config.provider_id,
            self.config.hidden.clone(),
            LocalVerification::ExpandLimit,
        )
        .map_err(|_| filesystem::stale())?;
        let moves = moves(&records, entries.values().map(AsRef::as_ref));
        if !moves.iter().any(|(moved, _, _)| moved == item) {
            return Err(filesystem::stale());
        }
        (self.inventory.follow(&scope, &moves)).map_err(|_| filesystem::stale())
    }
}

/// The records that have to move for their files to be found where they are recorded. Each file
/// has to be the only one of its item, and every path has to end up with one record.
fn moves<'a>(
    records: &[InventorySnapshot],
    entries: impl Iterator<Item = &'a crate::detectors::observation::LocalObservation>,
) -> Vec<(ItemId, u64, Path)> {
    let mut found: HashMap<_, Vec<_>> = HashMap::new();
    for entry in entries {
        if let Evidence::Known(identity) = &entry.identity {
            found.entry(identity).or_default().push(entry);
        }
    }
    let mut owners: HashMap<&Path, Vec<usize>> = HashMap::new();
    let mut away: HashMap<usize, &Path> = HashMap::new();
    for (position, record) in records.iter().enumerate() {
        if record.confirmed_trash_tombstone() {
            continue;
        }
        if let Some(path) = &record.local_path {
            owners.entry(path).or_default().push(position);
        }
        let unfinished = record.pending_operations.iter().any(|operation| {
            matches!(
                operation.state,
                OperationState::Pending
                    | OperationState::Running
                    | OperationState::AppliedUnconfirmed
            )
        });
        if unfinished || record.baseline.state != BaselineState::Synced {
            continue;
        }
        let Evidence::Known(identity) = &record.identity.local_identity else {
            continue;
        };
        if let Some([entry]) = found.get(identity).map(Vec::as_slice) {
            let place = entry.path.as_ref();
            if still_of(record, entry) && place != record.local_path.as_ref() {
                away.extend(place.map(|place| (position, place)));
            }
        }
    }
    // A record whose new place stays with another one cannot move, nor can those that need its own.
    let mut places: HashMap<&Path, usize> = HashMap::new();
    for place in away.values() {
        *places.entry(place).or_default() += 1;
    }
    away.retain(|_, place| places[place] == 1);
    loop {
        let stuck: Vec<_> = away
            .iter()
            .filter(|(_, place)| {
                (owners.get(*place).into_iter().flatten()).any(|owner| !away.contains_key(owner))
            })
            .map(|(position, _)| *position)
            .collect();
        if stuck.is_empty() {
            break;
        }
        for position in stuck {
            away.remove(&position);
        }
    }
    // Any other move is recorded once the service has it too.
    let mut needed: HashSet<usize> = HashSet::new();
    for (position, place) in &away {
        let confirmed = records[*position].baseline.local.as_ref();
        if confirmed.is_some_and(|old| old.path.as_ref() == Some(*place)) {
            needed.insert(*position);
        }
        if let Some(owners) = owners.get(*place) {
            needed.insert(*position);
            needed.extend(owners);
        }
    }
    let mut moves: Vec<_> = needed
        .into_iter()
        .filter_map(|position| {
            let record = &records[position];
            let item = record.identity.item_id.clone()?;
            Some((item, record.revision, away[&position].clone()))
        })
        .collect();
    moves.sort();
    moves
}
