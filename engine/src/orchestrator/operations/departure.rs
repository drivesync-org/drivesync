//! Ends what a selected folder knows about an item that left it.
//!
//! Takes the local copy of an item that the service moved to another selected folder.
//!
//! The item is no longer in this scope and is not in the trash of the service either, so none of
//! the ordinary operations describes it: a trash receipt would record a deletion that did not
//! happen. The copy goes to the trash of this computer and the record of the item ends, as if it
//! had never been in this folder. An interruption between both steps leaves a record without a
//! copy, and the same request only finishes it.
use super::{journal::ExecutionJournal, *};
use crate::detectors::File;

/// Keeps the trash destination for the verification that follows the rename. Nothing resumes
/// this effect after a restart, so nothing has to be durable.
struct Receipt {
    record: std::sync::Mutex<RecoveryRecord>,
    guard: crate::orchestrator::observations::Guard,
}

impl ExecutionJournal for Receipt {
    fn record(&self) -> RecoveryRecord {
        self.record.lock().unwrap().clone()
    }
    fn check_current(&self) -> Result<(), OperatorError> {
        if self.guard.current() {
            Ok(())
        } else {
            Err(OperatorError::new(
                OperatorErrorKind::ObservationInvalidated,
            ))
        }
    }
    fn checkpoint(&self, checkpoint: RecoveryCheckpoint) -> Result<(), OperatorError> {
        self.check_current()?;
        match checkpoint {
            RecoveryCheckpoint::LocalTrash(reference) => {
                self.record.lock().unwrap().local_trash = Some(reference);
                Ok(())
            }
            _ => Err(filesystem::stale()),
        }
    }
}

impl PersistingOperator {
    /// Ends the record of a deletion that both sides confirmed. No file is touched: the copy in
    /// the trash of the service stays there.
    pub(super) fn end_deleted_record(&self, file: &File) -> Result<Vec<ItemId>, OperatorError> {
        let item = file
            .identity
            .item_id
            .clone()
            .ok_or_else(filesystem::stale)?;
        let scope = InventoryScopeQuery {
            account_id: self.config.account_id.clone(),
            sync_root_id: self.config.sync_root_id.clone(),
        };
        if file.identity.account_id != scope.account_id
            || file.identity.sync_root_id != scope.sync_root_id
        {
            return Err(filesystem::stale());
        }
        let lookup = self.inventory.lookup_with_context(
            InventoryLookup {
                account_id: scope.account_id.clone(),
                sync_root_id: scope.sync_root_id.clone(),
                item_id: Some(item.clone()),
                remote_id: None,
                local_identity: Evidence::NotCollected,
                local_path: None,
            },
            None,
        );
        let stored = lookup.snapshot.ok_or_else(filesystem::stale)?;
        let deleted = stored.baseline.state == BaselineState::Synced
            && matches!((&stored.baseline.local, &stored.baseline.remote), (Some(local), Some(remote))
                if local.state == FileState::Absent
                    && remote.state == FileState::Absent
                    && remote.trashed == Evidence::Known(true));
        let unfinished = stored.pending_operations.iter().any(|operation| {
            matches!(
                operation.state,
                OperationState::Pending
                    | OperationState::Running
                    | OperationState::AppliedUnconfirmed
            )
        });
        if !deleted || unfinished || file.inventory_revision != Some(stored.revision) {
            return Err(filesystem::stale());
        }
        self.inventory
            .forget(&scope, &[(item.clone(), stored.revision)])
            .map_err(|_| filesystem::stale())?;
        Ok(vec![item])
    }

    pub(super) fn take_departed(
        &self,
        file: &File,
        guard: crate::orchestrator::observations::Guard,
    ) -> Result<Vec<ItemId>, OperatorError> {
        let item = file
            .identity
            .item_id
            .clone()
            .ok_or_else(filesystem::stale)?;
        if file.identity.account_id != self.config.account_id
            || file.identity.sync_root_id != self.config.sync_root_id
            || !self.config.trash_propagation_authorized
            || !matches!(
                file.remote.state,
                FileState::OutsideScope | FileState::Unknown
            )
        {
            return Err(filesystem::stale());
        }
        let lookup = self.inventory.lookup_with_context(
            InventoryLookup {
                account_id: self.config.account_id.clone(),
                sync_root_id: self.config.sync_root_id.clone(),
                item_id: Some(item.clone()),
                remote_id: None,
                local_identity: Evidence::NotCollected,
                local_path: None,
            },
            None,
        );
        let stored = lookup.snapshot.ok_or_else(filesystem::stale)?;
        let Some(confirmed) = &stored.baseline.local else {
            return Err(filesystem::stale());
        };
        if file.inventory_revision != Some(stored.revision)
            || stored.identity.remote_id != file.identity.remote_id
            || stored.baseline.state != BaselineState::Synced
            || confirmed.state != FileState::Present
            || stored.pending_operations.iter().any(|operation| {
                matches!(
                    operation.state,
                    OperationState::Pending
                        | OperationState::Running
                        | OperationState::AppliedUnconfirmed
                )
            })
        {
            return Err(filesystem::stale());
        }
        let path = confirmed.path.as_ref().ok_or_else(filesystem::stale)?;
        if confirmed.kind == Evidence::Known(FileKind::Directory) {
            // What is inside leaves first, each item by its own evidence.
            let query = InventoryScopeQuery {
                account_id: self.config.account_id.clone(),
                sync_root_id: self.config.sync_root_id.clone(),
            };
            let records = self
                .inventory
                .enumerate_with_context(query, None)
                .map_err(|_| filesystem::stale())?;
            if records.iter().any(|record| {
                record.identity.item_id.as_ref() != Some(&item)
                    && !self
                        .config
                        .hidden
                        .as_ref()
                        .is_some_and(|hidden| hidden.leaves_out_record(record))
                    && !record.confirmed_trash_tombstone()
                    && record
                        .local_path
                        .as_ref()
                        .is_some_and(|inside| inside != path && inside.starts_with(path))
            }) {
                return Err(filesystem::stale());
            }
        }
        match file.local.state {
            FileState::Absent => self.filesystem.check_absent(path)?,
            FileState::Present if crate::evidence::trash_local_matches(&file.local, confirmed) => {
                let request = ExecuteOperationRequest {
                    operation: Operation {
                        deletion_refusal: None,
                        conflict_id: None,
                        step: 1,
                        action: OperationAction::RemoveLocal,
                        item_ref: item.clone(),
                        depends_on: Vec::new(),
                        remote_id: file.identity.remote_id.clone(),
                        local_path: file.local.path.clone(),
                        name: None,
                        parent_id: None,
                        parent: None,
                        preconditions: None,
                    },
                    execution_id: Id(format!("departure-{}", item.0)),
                    expected_revision: Some(stored.revision),
                    identity: file.identity.clone(),
                    local: file.local.clone(),
                    remote: file.remote.clone(),
                    completed_steps: Vec::new(),
                };
                let record = recovery::record(&self.config, &request, &self.filesystem, None)?;
                let receipt = Receipt {
                    record: std::sync::Mutex::new(record),
                    guard,
                };
                receipt.check_current()?;
                self.filesystem.remove_to_trash(&request, Some(&receipt))?;
            }
            _ => return Err(filesystem::stale()),
        }
        self.forget_records(&crate::synchronization::SynchronizationItem {
            item_id: Some(item),
            remote_id: None,
            local_path: None,
            display_name: None,
        })
        .map_err(|_| filesystem::stale())
    }
}
