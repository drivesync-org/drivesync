//! Discards what the Inventory concluded about an item, at the user's request.
//!
//! Only records are dropped: no file is read, written or removed on either side. The next complete
//! readings find the item as they would find a new one, so equal copies are associated, different
//! ones become a conflict and an item present on one side only is copied to the other.
//!
//! A descriptor in place of a file is the exception. It has no content of its own to compare and
//! names its record, so the record stays while the descriptor does.
use super::*;
use crate::synchronization::{SynchronizationErrorKind, SynchronizationItem};

/// An interrupted effect that may keep the only copy of the previous content outside its place.
/// Its record is what brings that content back.
fn displaces_content(operation: &PendingOperation) -> bool {
    matches!(
        operation.state,
        OperationState::Pending | OperationState::Running | OperationState::AppliedUnconfirmed
    ) && matches!(
        operation.action,
        OperationAction::UpdateLocalContent | OperationAction::Materialize
    )
}

fn names(record: &InventorySnapshot, item: &SynchronizationItem) -> bool {
    if let Some(id) = &item.item_id {
        return record.identity.item_id.as_ref() == Some(id);
    }
    if let Some(id) = &item.remote_id {
        return record.identity.remote_id.as_ref() == Some(id);
    }
    item.local_path.is_some()
        && record.local_path == item.local_path
        && !record.confirmed_trash_tombstone()
}

impl PersistingOperator {
    /// Whether the last known local copy is a descriptor and something is still in its place.
    fn described(&self, record: &InventorySnapshot) -> bool {
        record
            .baseline
            .local
            .as_ref()
            .is_some_and(|local| crate::placeholder::descriptor(local).is_some())
            && record
                .local_path
                .as_ref()
                .is_some_and(|path| self.config.local_root.join(path).symlink_metadata().is_ok())
    }

    /// Forgets `item` and, for a folder, everything recorded inside it.
    pub(super) fn forget_records(
        &self,
        item: &SynchronizationItem,
    ) -> Result<Vec<ItemId>, SynchronizationErrorKind> {
        let unavailable = |_| SynchronizationErrorKind::InventoryUnavailable;
        let query = InventoryScopeQuery {
            account_id: self.config.account_id.clone(),
            sync_root_id: self.config.sync_root_id.clone(),
        };
        let mut records = self
            .inventory
            .enumerate_with_context(query.clone(), None)
            .map_err(unavailable)?;
        // Without a record there is nothing to discard: the new readings suffice.
        let Some(position) = records.iter().position(|record| names(record, item)) else {
            return Ok(Vec::new());
        };
        let folder = records[position].local_path.clone();
        let selected = records[position].identity.item_id.clone();
        records.retain(|record| {
            record.identity.item_id == selected
                || !record.confirmed_trash_tombstone()
                    && matches!((&folder, &record.local_path), (Some(folder), Some(path))
                        if path != folder && path.starts_with(folder))
        });
        if records
            .iter()
            .flat_map(|record| &record.pending_operations)
            .any(displaces_content)
        {
            return Err(SynchronizationErrorKind::ChangeUnfinished);
        }
        let revisions: Vec<_> = records
            .into_iter()
            .filter(|record| !self.described(record))
            .filter_map(|record| Some((record.identity.item_id?, record.revision)))
            .collect();
        self.inventory
            .forget(&query, &revisions)
            .map_err(unavailable)?;
        Ok(revisions.into_iter().map(|(item, _)| item).collect())
    }
}
