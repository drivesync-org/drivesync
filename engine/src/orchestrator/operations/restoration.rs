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
                || !crate::evidence::trash_source_matches(&retained, remote)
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
        self.confirmed_parent_with_context(local, remote, context)
            .map(|_| ())
            .ok_or_else(filesystem::stale)
    }
}
