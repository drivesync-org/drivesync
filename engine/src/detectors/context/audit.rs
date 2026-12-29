//! Read-only convergence attestation for a captured horizon, independent of GUI/queue idleness.
use super::*;
use crate::{
    inventory::models::{BaselineState, OperationState},
    models::LocalIdentity,
    synchronization::SynchronizationAudit,
};
use std::os::unix::fs::MetadataExt;
/// A symbolic link, or another entry that is neither a file nor a folder.
fn special(entry: &LocalObservation) -> bool {
    use crate::models::FileKind;
    matches!(
        entry.kind,
        Evidence::Known(FileKind::Symlink | FileKind::Unsupported)
    )
}

impl Context {
    #[cfg(test)]
    pub(crate) fn audit(
        &self,
        epoch: u64,
        expected: &LocalIdentity,
    ) -> Result<SynchronizationAudit, ContextError> {
        self.audit_with(
            epoch,
            epoch,
            expected,
            Trace::default(),
            crate::SynchronizationPreferences::default(),
        )
    }

    pub(in crate::detectors) fn audit_observed(
        &self,
        epoch: u64,
        remote_epoch: u64,
        expected: &LocalIdentity,
        activity: &ActivityGuard,
        preferences: crate::SynchronizationPreferences,
    ) -> Result<SynchronizationAudit, ContextError> {
        self.audit_with(
            epoch,
            remote_epoch,
            expected,
            Trace::new(activity),
            preferences,
        )
    }

    fn audit_with(
        &self,
        epoch: u64,
        remote_epoch: u64,
        expected: &LocalIdentity,
        trace: Trace<'_>,
        preferences: crate::SynchronizationPreferences,
    ) -> Result<SynchronizationAudit, ContextError> {
        let _round = trace
            .wait(Resource::Context, || self.rounds.lock())
            .map_err(|_| ContextError::InvalidCapture)?;
        let inventory_context = trace.inventory_context();
        let _execution = trace
            .wait(Resource::Inventory, || {
                self.inventory
                    .execution_lease_with_context(inventory_context.as_ref())
            })
            .map_err(|_| ContextError::InventoryUnavailable)?;
        let captures = trace
            .wait(Resource::Context, || self.captures.lock())
            .map_err(|_| ContextError::InvalidCapture)?;
        let local = captures.locals(trace);
        let remote = captures.remotes(trace);
        let root = std::fs::symlink_metadata(&self.config.local_root.0)
            .map_err(|_| ContextError::InvalidCapture)?;
        let root_matches = root.is_dir()
            && root.dev() == expected.device_id
            && root.ino() == expected.inode
            && crate::models::birth_ns(&root) == expected.birth_ns;
        if !root_matches {
            return Err(ContextError::InvalidCapture);
        }
        let coverage = [(&captures.local, epoch), (&captures.remote, remote_epoch)]
            .iter()
            .all(|(capture, required)| {
                capture.as_ref().is_some_and(|c| {
                    c.coverage == ObservationCoverage::Complete && c.collect_epoch >= *required
                })
            });
        let mut audit = SynchronizationAudit {
            roots: crate::synchronization::StartSynchronizationRequest {
                on_demand: self.on_demand(),
                account_id: self.config.account_id.clone(),
                local_root: self.config.local_root.0.clone(),
                remote_root_id: self.config.remote_root_id.clone(),
            },
            initial_complete: false,
            coverage_complete: coverage,
            epoch,
            local_entries: local.len(),
            remote_entries: remote.len(),
            inventory_items: 0,
            converged_items: 0,
            ignored_items: 0,
            preferences,
            unconfirmed_operations: 0,
            unresolved_conflicts: 0,
        };
        let mut owned_local = std::collections::BTreeSet::new();
        let mut owned_remote = std::collections::BTreeSet::new();
        // Records are read one at a time under the execution lease; only the facts needed
        // across records (owned replicas, shortcut IDs) are kept, never the scope itself.
        let mut shortcuts = std::collections::BTreeSet::new();
        let local_identities = std::cell::OnceCell::new();
        self.visit_snapshots(trace, |snapshot| {
            audit.inventory_items += 1;
            if snapshot.baseline.projection
                == Some(crate::inventory::models::ProjectionKind::RemoteOnlyShortcut)
            {
                shortcuts.extend(snapshot.identity.remote_id.clone());
            }
            audit.unconfirmed_operations += snapshot
                .pending_operations
                .iter()
                .filter(|p| {
                    matches!(
                        p.state,
                        OperationState::Pending
                            | OperationState::Running
                            | OperationState::AppliedUnconfirmed
                    )
                })
                .count();
            audit.unresolved_conflicts += usize::from(
                snapshot
                    .prior_conflict
                    .as_ref()
                    .is_some_and(|c| !c.resolved),
            );
            if snapshot.baseline.state != BaselineState::Synced {
                // Never synchronized and still a link: it is reported, and stands for no replica.
                let skipped = snapshot.identity.remote_id.is_none()
                    && snapshot
                        .local_path
                        .as_ref()
                        .and_then(|path| local.get(path))
                        .is_some_and(|entry| special(entry));
                let destination_only = match preferences.direction {
                    crate::SynchronizationDirection::DownloadOnly => snapshot
                        .identity
                        .remote_id
                        .as_ref()
                        .is_none_or(|id| !remote.contains_key(id)),
                    crate::SynchronizationDirection::UploadOnly => snapshot
                        .local_path
                        .as_ref()
                        .is_none_or(|path| !local.contains_key(path)),
                    crate::SynchronizationDirection::Bidirectional => false,
                };
                // Never associated and gone from the computer: it stands for no replica. Every
                // observed file still needs another owner.
                let abandoned = snapshot.identity.remote_id.is_none()
                    && snapshot
                        .local_path
                        .as_ref()
                        .is_some_and(|path| !local.contains_key(path));
                if destination_only || abandoned || skipped {
                    audit.ignored_items += 1;
                    if let Some(path) = &snapshot.local_path {
                        if local.contains_key(path) {
                            owned_local.insert(path.clone());
                        }
                    }
                    if let Some(id) = &snapshot.identity.remote_id {
                        if remote.contains_key(id) {
                            owned_remote.insert(id.clone());
                        }
                    }
                }
                return;
            }
            let (Some(old_local), Some(old_remote), Some(id)) = (
                &snapshot.baseline.local,
                &snapshot.baseline.remote,
                &snapshot.identity.remote_id,
            ) else {
                return;
            };
            let Some(current_remote) = remote.get(id).map(|r| remote_state((*r).clone())) else {
                return;
            };
            let Some(path) = &snapshot.local_path else {
                return;
            };
            let local_matches = if old_local.state == FileState::Absent {
                local.get(path).is_none_or(|entry| {
                    crate::evidence::another_incarnation(
                        &entry.identity,
                        &snapshot.identity.local_identity,
                    )
                }) && local_identities
                    .get_or_init(|| {
                        local
                            .values()
                            .map(|l| (&l.identity, *l))
                            .collect::<std::collections::HashMap<_, _>>()
                    })
                    .get(&snapshot.identity.local_identity)
                    .is_none_or(|entry| {
                        crate::evidence::recycled(&local_state((*entry).clone()), old_local)
                    })
            } else {
                local.get(path).is_some_and(|l| {
                    let mut content = local_state((*l).clone());
                    content.modified_at = old_local.modified_at.clone();
                    content.changed_at = old_local.changed_at.clone();
                    crate::conflicts::local_matches(&content, old_local)
                        && l.identity == snapshot.identity.local_identity
                })
            };
            let remote_matches =
                crate::evidence::confirmed_remote_matches(&current_remote, old_remote);
            let ignored = match preferences.direction {
                crate::SynchronizationDirection::DownloadOnly => remote_matches && !local_matches,
                crate::SynchronizationDirection::UploadOnly => local_matches && !remote_matches,
                crate::SynchronizationDirection::Bidirectional => false,
            } || (!preferences.propagate_deletions
                && ((local_matches
                    && current_remote.state == FileState::Absent
                    && current_remote.trashed == Evidence::Known(true))
                    || (remote_matches && !local.contains_key(path))));
            if (local_matches && remote_matches) || ignored {
                if ignored {
                    audit.ignored_items += 1;
                } else {
                    audit.converged_items += 1;
                }
                owned_remote.insert(id.clone());
                if local.contains_key(path) {
                    owned_local.insert(path.clone());
                }
            }
        })?;
        let mut checking = trace.batch(Work::Audit, local.len() + remote.len());
        let digest_valid = |checksum: &Evidence<crate::models::Checksum>| matches!(checksum,Evidence::Known(c) if crate::providers::valid_checksum(c));
        // Nothing of a deleted file is kept here, so a digest the provider leaves out is no gap.
        let deleted = |r: &RemoteObservation| {
            r.state == FileState::Absent && r.trashed == Evidence::Known(true)
        };
        let representable=local.values().inspect(|_| checking.advance()).all(|l| special(l)||matches!(&l.name,Evidence::Known(n) if crate::projections::valid_name(n))&&matches!(l.kind,Evidence::Known(crate::models::FileKind::Regular|crate::models::FileKind::Directory))&&(l.kind!=Evidence::Known(crate::models::FileKind::Regular)||digest_valid(&l.checksum)))
            && remote.values().inspect(|_| checking.advance()).all(|r| matches!((&r.name,&r.mime_type),(Evidence::Known(n),Evidence::Known(m)) if crate::projections::local_name(n,m).is_some()&&match crate::providers::kind(m) {crate::providers::RemoteKind::Binary=>deleted(r)||r.remote_id.as_ref().is_some_and(|id| shortcuts.contains(id))||(digest_valid(&r.checksum)&&matches!(r.size,Evidence::Known(_))),crate::providers::RemoteKind::Directory|crate::providers::RemoteKind::NativeDocument=>true,_=>false}));
        checking.finish();
        // Every observed item must have exactly one proven replica owner; names never supply identity.
        // Links and special files have none, since they are never synchronized.
        let local_owned = preferences.direction == crate::SynchronizationDirection::DownloadOnly
            || local
                .iter()
                .all(|(path, entry)| special(entry) || owned_local.contains(path));
        let remote_owned = preferences.direction == crate::SynchronizationDirection::UploadOnly
            || (owned_remote.len() == remote.len()
                && remote.iter().all(|(id, r)| {
                    owned_remote.contains(id)
                        && matches!(r.state, FileState::Present | FileState::Absent)
                }));
        audit.initial_complete = representable
            && coverage
            && local_owned
            && remote_owned
            && audit.converged_items + audit.ignored_items == audit.inventory_items
            && audit.unconfirmed_operations == 0
            && audit.unresolved_conflicts == 0;
        Ok(audit)
    }
}
