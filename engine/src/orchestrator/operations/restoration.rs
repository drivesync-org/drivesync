//! Admission for deletion undo, bound to an existing unchanged baseline: a refused deletion, or
//! a file put back after its deletion was confirmed.
use super::*;
impl PersistingOperator {
    pub(super) fn validate_restoration(
        &self,
        r: &ExecuteOperationRequest,
        stored: &InventorySnapshot,
        context: Option<&ActivityContext>,
    ) -> Result<(), OperatorError> {
        if stored.baseline.state != BaselineState::Synced {
            return Err(filesystem::stale());
        }
        let (Some(local), Some(remote)) = (&stored.baseline.local, &stored.baseline.remote) else {
            return Err(filesystem::stale());
        };
        let Some(refusal) = &r.operation.deletion_refusal else {
            return if r.operation.action == OperationAction::RestoreRemote
                && crate::evidence::returned_after_deletion(&r.local, &r.remote, local, remote)
            {
                self.confirm_restored_parent(r, context)
            } else {
                Err(filesystem::stale())
            };
        };
        if refusal.0.is_empty()
            || local.state != FileState::Present
            || remote.state != FileState::Present
            || remote.trashed != Evidence::Known(false)
        {
            return Err(filesystem::stale());
        }
        if r.operation.action == OperationAction::ConfirmBaseline {
            return Ok(());
        }
        self.confirm_restored_parent(r, context)?;
        if r.operation.action == OperationAction::RestoreRemote {
            let mut retained = r.remote.clone();
            retained.state = FileState::Present;
            retained.trashed = Evidence::Known(false);
            if r.local.state != FileState::Present
                || r.remote.state != FileState::Absent
                || r.remote.trashed != Evidence::Known(true)
                || !crate::evidence::trash_local_matches(&r.local, local)
                || !crate::evidence::returnable_source_matches(&retained, remote)
            {
                return Err(filesystem::stale());
            }
        } else {
            if r.local.state != FileState::Absent
                || !crate::evidence::trash_source_matches(&r.remote, remote)
            {
                return Err(filesystem::stale());
            }
            self.filesystem.confirm_scope_absence(
                local,
                &self.config.sync_root_id,
                &self.config.provider_id,
            )?;
        }
        Ok(())
    }

    fn confirm_restored_parent(
        &self,
        r: &ExecuteOperationRequest,
        context: Option<&ActivityContext>,
    ) -> Result<(), OperatorError> {
        let (Evidence::Known(local), Evidence::Known(remote)) =
            (&r.local.parent, &r.remote.parents)
        else {
            return Err(filesystem::stale());
        };
        if self
            .confirmed_parent_with_context(local, remote, context)
            .is_some()
        {
            return Ok(());
        }
        let recreated = self
            .recreated_parent(local, remote, context)
            .ok_or_else(filesystem::stale)?;
        if r.operation.parent_id.as_ref() != Some(&recreated.remote_id) {
            return Err(filesystem::stale());
        }
        Ok(())
    }

    /// The folder that replaced the recorded one, at the same local path, in a provider that
    /// does not restore folders. The items deleted with the old folder still record it.
    pub(super) fn recreated_parent(
        &self,
        local_parent: &std::path::Path,
        remote_parents: &[RemoteId],
        context: Option<&ActivityContext>,
    ) -> Option<ParentAssociation> {
        if crate::providers::restores_folders(&self.config.provider_id)
            || local_parent.as_os_str().is_empty()
            || remote_parents.len() != 1
        {
            return None;
        }
        let find = |remote_id, local_path| {
            self.inventory.lookup_with_context(
                InventoryLookup {
                    account_id: self.config.account_id.clone(),
                    sync_root_id: self.config.sync_root_id.clone(),
                    item_id: None,
                    remote_id,
                    local_identity: Evidence::NotCollected,
                    local_path,
                },
                context,
            )
        };
        if find(Some(remote_parents[0].clone()), None).status != InventoryLookupStatus::NotFound {
            return None;
        }
        let folder = find(None, Some(local_parent.to_path_buf())).snapshot?;
        self.confirmed_parent_with_context(local_parent, &[folder.identity.remote_id?], context)?
    }
}
