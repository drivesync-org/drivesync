//! Execution with fixed scope, optimistic persistence, and explicit uncertain effects.
pub(crate) mod activity;
#[path = "../../providers/cloud/execution/mod.rs"]
mod cloud;
mod conflicts;
mod departure;
mod filesystem;
mod following;
mod forget;
// Keep descriptor and journal capabilities private to the Operations executor boundary.
#[path = "../../providers/google/execution/mod.rs"]
mod google;
mod interfaces;
#[cfg(test)]
pub(super) use interfaces::RecoveryObserver;
mod journal;
pub(super) mod models;
mod recovery;
mod restoration;
mod trash;
use crate::{
    accounts::{Accounts, GetAccountRequest},
    activity::ActivityContext,
    inventory::{models::*, Inventory},
    models::*,
};
#[cfg(test)]
pub(super) use activity::Activity;
pub(super) use activity::{ActivityInbox, ActivitySnapshot, Scope as ActivityScope};
use activity::{Effect, Kind, Outcome, Phase, Span, State, Wait};
#[cfg(test)]
pub(super) use activity::{
    Phase as OperationPhase, State as OperationActivityState, Wait as OperationWait,
};
use filesystem::Filesystem;
#[cfg(test)]
use interfaces::EffectFuture;
#[cfg(test)]
pub(super) use interfaces::RecoveryFuture;
use interfaces::RemoteExecutor;
#[allow(unused_imports)]
pub(super) use interfaces::{OperationFuture, Operator, OperatorFactory};
#[cfg(test)]
use journal::ExecutionJournal;
use journal::Journal;
use models::*;
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

/// Dispatches to the executor of the account's registered provider; an unknown provider
/// is unsupported and never falls back to another one.
pub(super) struct DefaultOperatorFactory {
    accounts: Accounts,
    inventory: Arc<Inventory>,
    providers: crate::providers::Providers,
}
impl DefaultOperatorFactory {
    pub(super) fn new(
        accounts: Accounts,
        inventory: Arc<Inventory>,
        providers: crate::providers::Providers,
    ) -> Self {
        Self {
            accounts,
            inventory,
            providers,
        }
    }
    /// The remote executor compiled in Operations for `provider`, if there is one.
    fn executor(
        &self,
        provider: &dyn crate::providers::Provider,
    ) -> Option<Arc<dyn RemoteExecutor>> {
        let any = provider.as_any();
        if let Some(google) = any.downcast_ref::<crate::providers::google::GoogleProvider>() {
            return Some(Arc::new(google::GoogleOperator::new(
                self.accounts.clone(),
                google.client().clone(),
            )));
        }
        if let Some(cloud) = any.downcast_ref::<crate::providers::cloud::CloudProvider>() {
            return Some(Arc::new(cloud::CloudOperator::new(
                self.accounts.clone(),
                cloud,
            )));
        }
        None
    }
}
impl OperatorFactory for DefaultOperatorFactory {
    fn create(&self, config: OperatorConfig) -> Result<Box<dyn Operator>, OperatorError> {
        // A provider whose storage the Engine cannot yet synchronize safely is refused
        // before any operation, rather than discovered through a failed recovery.
        let remote = self
            .providers
            .get(&config.provider_id)
            .filter(|provider| provider.capabilities().synchronizable())
            .and_then(|provider| self.executor(provider.as_ref()))
            .ok_or_else(|| OperatorError::new(OperatorErrorKind::UnsupportedProvider))?;
        let account = self
            .accounts
            .get(GetAccountRequest {
                account_id: config.account_id.clone(),
            })
            .map_err(|_| OperatorError::new(OperatorErrorKind::PermissionDenied))?
            .account;
        if account.provider != config.provider_id {
            return Err(OperatorError::new(OperatorErrorKind::PermissionDenied));
        }
        if config.sync_root_id.0.is_empty() || config.remote_root_id.0.is_empty() {
            return Err(filesystem::invalid());
        }
        let filesystem = Filesystem::open(&config.local_root)?.hashing(
            crate::providers::ContentStrategy::for_provider(&config.provider_id)
                .ok_or_else(|| OperatorError::new(OperatorErrorKind::UnsupportedProvider))?,
        );
        let filesystem = filesystem
            .recorded_by(self.inventory.clone(), config.account_id.clone())
            .leaving_out(config.hidden.clone());
        if config
            .expected_root_identity
            .as_ref()
            .is_some_and(|expected| filesystem.root_identity().ok().as_ref() != Some(expected))
        {
            return Err(filesystem::stale());
        }
        filesystem.remove_abandoned_downloads();
        Ok(Box::new(PersistingOperator {
            config,
            inventory: self.inventory.clone(),
            filesystem,
            remote,
            gate: tokio::sync::RwLock::new(()),
            portal_scope: std::sync::Mutex::default(),
        }))
    }
}
/// Whether the local folder of an item must still be where Inventory associates it.
#[derive(Clone, Copy, PartialEq)]
enum ParentCheck {
    Present,
    /// The effect was sent while it was. A folder that was moved or deleted since is a later
    /// change, compared with the baseline that this effect leaves.
    WhenSent,
}
impl ParentCheck {
    /// An action that only reads the local item is confirmed wherever its folder is by now.
    fn after(action: OperationAction) -> Self {
        match action {
            OperationAction::UpdateRemoteContent
            | OperationAction::Upload
            | OperationAction::CreateRemoteDirectory
            | OperationAction::RenameRemote
            | OperationAction::MoveRemote => Self::WhenSent,
            _ => Self::Present,
        }
    }
}

struct PersistingOperator {
    config: OperatorConfig,
    inventory: Arc<Inventory>,
    filesystem: Filesystem,
    remote: Arc<dyn RemoteExecutor>,
    gate: tokio::sync::RwLock<()>,
    /// Local identities of one complete scope scan, shared by consecutive Portal identity
    /// refreshes. See [`PortalScope`].
    portal_scope: std::sync::Mutex<Option<PortalScope>>,
}

/// Identity counts from one complete local scope scan under a verified Portal root.
///
/// Document Portal FUSE renumbers every inode on each mount, so after a reboot every
/// synchronized item is revalidated once. Each revalidation needs a complete scan proving
/// that the item's new identity is unique and its old one is gone. Scanning the whole scope
/// for every item made that pass quadratic: on an account with 4,566 items it confirmed about
/// 18 items per minute and kept the scope unverified for hours. Revalidations only write the
/// Inventory, so they share one scan for a short time. Any other operation discards it, and
/// the per-item checks of the current path identity and its link count still run fresh.
struct PortalScope {
    scanned: std::time::Instant,
    identities: std::collections::HashMap<crate::models::LocalIdentity, usize>,
}

/// Discards the shared scan when an operation that may change the local scope ends.
struct PortalScopeDiscard<'a>(&'a std::sync::Mutex<Option<PortalScope>>);

impl Drop for PortalScopeDiscard<'_> {
    fn drop(&mut self) {
        *self.0.lock().unwrap() = None;
    }
}

impl PortalScope {
    const REUSE: std::time::Duration = std::time::Duration::from_secs(30);

    fn count(&self, identity: &Evidence<crate::models::LocalIdentity>) -> usize {
        match identity {
            Evidence::Known(identity) => self.identities.get(identity).copied().unwrap_or(0),
            _ => 0,
        }
    }
}
pub(super) fn now() -> DateTime {
    DateTime {
        unix_millis: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(i64::MAX as u128) as i64,
    }
}
/// Whether an entry is still the confirmed file of an item, and not a later one with its inode.
fn still_of(
    stored: &InventorySnapshot,
    entry: &crate::detectors::observation::LocalObservation,
) -> bool {
    entry.identity == stored.identity.local_identity
        && !stored.baseline.local.as_ref().is_some_and(|old| {
            crate::evidence::recycled(&crate::detectors::local_state(entry.clone()), old)
        })
}

impl PersistingOperator {
    fn write(
        &self,
        request: &ExecuteOperationRequest,
        revision: Option<u64>,
        effect: PersistedEffect,
    ) -> InventoryWriteResult {
        let phase = match &effect {
            PersistedEffect::Pending(_) => Phase::RecordIntent,
            PersistedEffect::OperationConfirmed
            | PersistedEffect::BaselineConfirmed { .. }
            | PersistedEffect::ItemRegistered { .. }
            | PersistedEffect::ConvergenceConfirmed { .. } => Phase::Confirm,
            _ => Phase::PersistEffect,
        };
        activity::persist(phase, |context| {
            self.inventory.write_with_context(
                InventoryWrite {
                    operation_id: request.execution_id.clone(),
                    item_id: request.operation.item_ref.clone(),
                    identity: request.identity.clone(),
                    expected_revision: revision,
                    effect,
                    recorded_at: now(),
                },
                context,
            )
        })
    }
    /// Only corresponding, equivalent current replicas may replace a synchronization baseline.
    #[cfg(test)]
    fn convergence(&self, effect: &AppliedEffect) -> Option<(Baseline, Option<ParentAssociation>)> {
        self.convergence_with_context(effect, ParentCheck::Present, None)
    }

    fn convergence_with_context(
        &self,
        effect: &AppliedEffect,
        check: ParentCheck,
        context: Option<&ActivityContext>,
    ) -> Option<(Baseline, Option<ParentAssociation>)> {
        if !effect.verified {
            return None;
        }
        let local = effect.local.as_ref()?;
        let remote = effect.remote.as_ref()?;
        if !crate::evidence::equivalent(local, remote) {
            return None;
        }
        let (Evidence::Known(local_parent), Evidence::Known(remote_parents)) =
            (&local.parent, &remote.parents)
        else {
            return None;
        };
        let parent = if local.state == FileState::Absent
            && remote.state == FileState::Absent
            && remote.trashed == Evidence::Known(true)
        {
            self.confirmed_trash_parent(
                OperationAction::TrashRemote,
                local_parent,
                remote_parents,
                context,
            )?
        } else {
            self.parent_association(local_parent, remote_parents, check, context)?
        };
        Some((self.baseline_of(local, remote), parent))
    }

    fn baseline_of(&self, local: &LocalState, remote: &RemoteState) -> Baseline {
        Baseline {
            state: BaselineState::Synced,
            local: Some(local.clone()),
            remote: Some(remote.clone()),
            confirmed_at: Some(now()),
            projection: Some(
                if matches!(
                    local.representation,
                    Evidence::Known(crate::placeholder::LocalRepresentation::Placeholder(_))
                ) {
                    ProjectionKind::RemoteOnlyShortcut
                } else if crate::projections::workspace(remote) {
                    ProjectionKind::NativeDocumentShortcut
                } else {
                    ProjectionKind::Native
                },
            ),
            adopted: crate::placeholder::descriptor(local).is_some_and(|descriptor| {
                descriptor.identity().account_id != self.config.account_id
                    || descriptor.identity().sync_root_id != self.config.sync_root_id
            }),
        }
    }
    /// Initial child effects require an existing confirmed parent association before dispatch.
    fn confirmed_parent_with_context(
        &self,
        local_parent: &std::path::Path,
        remote_parents: &[RemoteId],
        context: Option<&ActivityContext>,
    ) -> Option<Option<ParentAssociation>> {
        self.parent_association(local_parent, remote_parents, ParentCheck::Present, context)
    }

    fn parent_association(
        &self,
        local_parent: &std::path::Path,
        remote_parents: &[RemoteId],
        check: ParentCheck,
        context: Option<&ActivityContext>,
    ) -> Option<Option<ParentAssociation>> {
        if remote_parents.len() != 1 {
            return None;
        }
        let parent = if local_parent.as_os_str().is_empty()
            && remote_parents[0] == self.config.remote_root_id
        {
            None
        } else {
            let lookup = self.inventory.lookup_with_context(
                InventoryLookup {
                    account_id: self.config.account_id.clone(),
                    sync_root_id: self.config.sync_root_id.clone(),
                    item_id: None,
                    remote_id: Some(remote_parents[0].clone()),
                    local_identity: Evidence::NotCollected,
                    local_path: Some(local_parent.to_path_buf()),
                },
                context,
            );
            if lookup.status != InventoryLookupStatus::Found {
                return None;
            }
            let snapshot = lookup.snapshot?;
            let expected = snapshot.baseline.local.as_ref()?;
            if expected.kind != Evidence::Known(FileKind::Directory)
                || (check == ParentCheck::Present
                    && !self.filesystem.observe(local_parent).is_ok_and(|current| {
                        current.kind == expected.kind
                            && current.identity == snapshot.identity.local_identity
                    }))
                || snapshot.local_path.as_deref() != Some(local_parent)
                || snapshot.baseline.state != BaselineState::Synced
                || snapshot.pending_operations.iter().any(|op| {
                    matches!(
                        op.state,
                        OperationState::Pending
                            | OperationState::Running
                            | OperationState::AppliedUnconfirmed
                    )
                })
            {
                return None;
            }
            Some(ParentAssociation {
                item_id: snapshot.identity.item_id?,
                revision: snapshot.revision,
                remote_id: remote_parents[0].clone(),
                local_path: local_parent.to_path_buf(),
            })
        };
        Some(parent)
    }
    #[cfg(test)]
    fn baseline(&self, effect: &AppliedEffect) -> Option<Baseline> {
        self.convergence(effect).map(|(baseline, _)| baseline)
    }

    /// Confirms a Document Portal identity refresh from local evidence alone.
    ///
    /// Document Portal FUSE renumbers every inode on each mount, so after a reboot every
    /// synchronized item is confirmed again although neither replica changed. Reading the
    /// item, its destination and every ancestor from Drive cost about 39 requests per item:
    /// 4,566 items took hours. When the current complete remote observation still matches the
    /// stored baseline, the remote side has nothing new to prove; the scope scan in
    /// `validate_replacement` and the current local identity checked here are the evidence.
    fn portal_identity_refresh(&self, r: &ExecuteOperationRequest) -> Option<AppliedEffect> {
        if !self.config.verified_portal_root
            || r.operation.action != OperationAction::ConfirmBaseline
            || r.operation.conflict_id.is_some()
        {
            return None;
        }
        let stored = self
            .inventory
            .lookup(InventoryLookup {
                account_id: r.identity.account_id.clone(),
                sync_root_id: r.identity.sync_root_id.clone(),
                item_id: r.identity.item_id.clone(),
                remote_id: None,
                local_identity: Evidence::NotCollected,
                local_path: None,
            })
            .snapshot?;
        let (old_local, old_remote) = stored
            .baseline
            .local
            .as_ref()
            .zip(stored.baseline.remote.as_ref())?;
        let unchanged = stored.baseline.state == BaselineState::Synced
            && stored.identity.remote_id == r.identity.remote_id
            && stored.identity.local_identity != r.local.identity
            && r.remote.state == FileState::Present
            && crate::conflicts::remote_matches(old_remote, &r.remote)
            && old_local.path == r.local.path
            && old_local.name == r.local.name
            && old_local.parent == r.local.parent
            && old_local.kind == r.local.kind
            && old_local.size == r.local.size
            && old_local.checksum == r.local.checksum
            && old_local.representation == r.local.representation;
        if !unchanged {
            return None;
        }
        let local = self.filesystem.check(&r.local).ok()?;
        Some(AppliedEffect {
            local: Some(local),
            remote: Some(r.remote.clone()),
            remote_id: r.identity.remote_id.clone(),
            verified: true,
        })
    }

    /// Confirms an item removed on both sides. No replica changes: the complete observations the
    /// plan was made from already show both absences, and only its local slot is checked again.
    fn confirmed_absence(&self, r: &ExecuteOperationRequest) -> Option<AppliedEffect> {
        if r.operation.action != OperationAction::ConfirmBaseline
            || r.operation.conflict_id.is_some()
        {
            return None;
        }
        let stored = self
            .inventory
            .lookup(InventoryLookup {
                account_id: r.identity.account_id.clone(),
                sync_root_id: r.identity.sync_root_id.clone(),
                item_id: r.identity.item_id.clone(),
                remote_id: None,
                local_identity: Evidence::NotCollected,
                local_path: None,
            })
            .snapshot?;
        if stored.identity.remote_id != r.remote.id
            || !crate::evidence::deleted_on_both_sides(&r.local, &r.remote, &stored.baseline)
        {
            return None;
        }
        // Another item may already use the name.
        let path = r.local.path.as_deref()?;
        if self.filesystem.check_absent(path).is_err()
            && self.filesystem.observe(path).ok()?.identity == r.local.identity
        {
            return None;
        }
        Some(AppliedEffect {
            local: Some(r.local.clone()),
            remote: Some(r.remote.clone()),
            remote_id: r.identity.remote_id.clone(),
            verified: true,
        })
    }

    async fn metadata(
        &self,
        r: &ExecuteOperationRequest,
        mut result: OperationResult,
        span: &Span,
        guard: Option<&crate::orchestrator::observations::Guard>,
    ) -> OperationResult {
        let action = r.operation.action;
        if action == OperationAction::Adopt && !self.config.initial_association_authorized {
            result.error = Some(filesystem::stale().failure());
            return result;
        }
        let absence = self.confirmed_absence(r);
        let absent = absence.is_some();
        let refreshed = absence.or_else(|| self.portal_identity_refresh(r));
        let effect = match match refreshed {
            Some(effect) => Ok(effect),
            None => {
                self.remote
                    .execute(&self.config, r, &self.filesystem, None)
                    .await
            }
        } {
            Ok(effect) if effect.verified => effect,
            _ => {
                result.error = Some(filesystem::stale().failure());
                return result;
            }
        };
        let persisted = if action == OperationAction::RegisterIdentity {
            if r.expected_revision != Some(0)
                || !matches!((&effect.local,&effect.remote),
                (Some(local),Some(remote)) if (local.state == FileState::Present && remote.state == FileState::Absent) || (local.state == FileState::Absent && remote.state == FileState::Present))
                    && !(r.remote_only()
                        && effect.local.is_none()
                        && effect
                            .remote
                            .as_ref()
                            .is_some_and(|remote| remote.state == FileState::Present))
            {
                result.error = Some(filesystem::stale().failure());
                return result;
            }
            PersistedEffect::ItemRegistered {
                local_path: effect
                    .local
                    .as_ref()
                    .filter(|s| s.state == FileState::Present)
                    .and_then(|s| s.path.clone()),
            }
        } else {
            let inventory_context = span.activity_context();
            let converged = if absent {
                // The replicas may have differed when they were removed, and their folder may
                // be gone as well.
                match (&effect.local, &effect.remote) {
                    (Some(local), Some(remote)) => Some((self.baseline_of(local, remote), None)),
                    _ => None,
                }
            } else {
                self.convergence_with_context(
                    &effect,
                    ParentCheck::Present,
                    inventory_context.as_ref(),
                )
            };
            let Some((baseline, parent)) = converged else {
                result.error = Some(filesystem::stale().failure());
                return result;
            };
            PersistedEffect::ConvergenceConfirmed {
                baseline,
                effect: Box::new(effect.clone()),
                parent,
            }
        };
        // No external effect is dispatched: this single transaction is the whole metadata action.
        let mut current = r.clone();
        if let Some(local) = &effect.local {
            current.identity.local_identity = local.identity.clone();
        }
        current.identity.remote_id = effect.remote_id.clone();
        span.phase(Phase::Confirm, State::Running);
        if guard.is_some_and(|guard| !guard.current()) {
            result.error =
                Some(OperatorError::new(OperatorErrorKind::ObservationInvalidated).failure());
            return result;
        }
        let receipt = self.write(&current, r.expected_revision, persisted);
        span.receipt(receipt.status);
        if receipt.status == WriteStatus::Written {
            span.effect(Effect::Verified, true);
        } else {
            result.error = Some(unrecorded(&receipt, r.expected_revision).failure());
        }
        result.status = if receipt.status == WriteStatus::Written {
            OperationResultStatus::Succeeded
        } else {
            OperationResultStatus::Skipped
        };
        result.inventory_write = Some(receipt);
        result.effect = Some(effect);
        result.completed_at = Some(now());
        result
    }
    /// Revalidate a synchronized slot after a complete, unambiguous rescan.
    /// Directory and managed-reference identity refresh requires verified Portal admission.
    fn validate_replacement(
        &self,
        r: &ExecuteOperationRequest,
        stored: &InventorySnapshot,
    ) -> Result<(), OperatorError> {
        use crate::detectors::{verify_local_scope, LocalVerification};
        use std::os::unix::fs::MetadataExt;
        let portal_revalidation = self.config.verified_portal_root
            && r.operation.action == OperationAction::ConfirmBaseline
            && stored
                .baseline
                .local
                .as_ref()
                .zip(stored.baseline.remote.as_ref())
                .is_some_and(|(local, remote)| {
                    crate::evidence::portal_directory_slot(&r.local, local, &r.remote, remote)
                        || crate::evidence::portal_reference_slot(
                            &r.local,
                            &r.remote,
                            &stored.baseline,
                            &stored.identity,
                        )
                        || crate::evidence::portal_placeholder_slot(
                            &r.local,
                            &r.remote,
                            &stored.baseline,
                            &stored.identity,
                        )
                });
        let first_upload = stored.never_sent()
            && matches!(
                r.operation.action,
                OperationAction::Upload | OperationAction::CreateRemoteDirectory
            );
        if first_upload {
            if stored.local_path != r.local.path {
                return Err(filesystem::stale());
            }
        } else if (!matches!(
            r.operation.action,
            OperationAction::UpdateRemoteContent
                | OperationAction::ConfirmBaseline
                | OperationAction::RenameLocal
                | OperationAction::MoveLocal
        ) && r.operation.conflict_id.is_none())
            || stored.baseline.state != BaselineState::Synced
            || stored.local_path != r.local.path
            || !stored.baseline.local.as_ref().is_some_and(|old| {
                old.path == r.local.path
                    && (old.kind == Evidence::Known(FileKind::Regular) || portal_revalidation)
            })
            || !stored.baseline.remote.as_ref().is_some_and(|old| {
                // Following a new name or folder leaves both contents as they are.
                matches!(
                    r.operation.action,
                    OperationAction::RenameLocal | OperationAction::MoveLocal
                ) || crate::evidence::unmodified_binary(&r.remote, old)
                    || r.operation.conflict_id.is_some()
                    || portal_revalidation
            })
            || (r.local.kind != Evidence::Known(FileKind::Regular) && !portal_revalidation)
        {
            return Err(filesystem::stale());
        }
        let path = r.local.path.as_deref().ok_or_else(filesystem::stale)?;
        if r.local.kind != Evidence::Known(FileKind::Directory)
            && self
                .filesystem
                .read(path)?
                .metadata()
                .map_err(filesystem::error)?
                .nlink()
                != 1
        {
            return Err(filesystem::stale());
        }
        self.filesystem.check(&r.local)?;
        let scan = || {
            activity::measured(Phase::VerifyLocalScope, State::Running, || {
                verify_local_scope(
                    self.config.local_root.clone(),
                    self.config.sync_root_id.clone(),
                    &self.config.provider_id,
                    self.config.hidden.clone(),
                    LocalVerification::ExpandLimit,
                )
                .map_err(|_| filesystem::stale())
            })
        };
        if !portal_revalidation {
            let entries = scan()?;
            if entries
                .values()
                .any(|entry| still_of(stored, entry) && !self.confirmed_as_another(stored, entry))
                || entries
                    .values()
                    .filter(|e| e.identity == r.local.identity)
                    .count()
                    != 1
            {
                return Err(filesystem::stale());
            }
            return Ok(());
        }
        let mut shared = self.portal_scope.lock().unwrap();
        if shared
            .as_ref()
            .is_none_or(|scope| scope.scanned.elapsed() > PortalScope::REUSE)
        {
            let scanned = std::time::Instant::now();
            let mut identities = std::collections::HashMap::new();
            for entry in scan()?.into_values() {
                if let Evidence::Known(identity) = &entry.identity {
                    *identities.entry(identity.clone()).or_insert(0) += 1;
                }
            }
            *shared = Some(PortalScope {
                scanned,
                identities,
            });
        }
        let scope = shared.as_ref().expect("scope scanned above");
        if scope.count(&stored.identity.local_identity) != 0 || scope.count(&r.local.identity) != 1
        {
            return Err(filesystem::stale());
        }
        Ok(())
    }
    /// Whether the former file of an item took the place of another one and was confirmed as that
    /// one, so that it no longer says where the first item is.
    fn confirmed_as_another(
        &self,
        stored: &InventorySnapshot,
        entry: &crate::detectors::observation::LocalObservation,
    ) -> bool {
        let found = self.inventory.lookup(InventoryLookup {
            account_id: stored.identity.account_id.clone(),
            sync_root_id: stored.identity.sync_root_id.clone(),
            item_id: None,
            remote_id: None,
            local_identity: Evidence::NotCollected,
            local_path: entry.path.clone(),
        });
        found.status == InventoryLookupStatus::Found
            && found.snapshot.is_some_and(|other| {
                other.identity.item_id != stored.identity.item_id
                    && other.baseline.state == BaselineState::Synced
                    && other.identity.local_identity == entry.identity
                    && other
                        .baseline
                        .local
                        .is_some_and(|old| old.path == entry.path && old.identity == entry.identity)
            })
    }
    /// Whether every item that has the inode of this file had another file there. See
    /// [`crate::evidence::recycled`].
    fn names_former_files(&self, r: &ExecuteOperationRequest) -> bool {
        let unborn =
            matches!(&r.local.identity, Evidence::Known(identity) if identity.birth_ns.is_none());
        let records = unborn.then(|| {
            self.inventory
                .enumerate(crate::inventory::models::InventoryScopeQuery {
                    account_id: r.identity.account_id.clone(),
                    sync_root_id: r.identity.sync_root_id.clone(),
                })
        });
        let Some(Ok(records)) = records else {
            return false;
        };
        records
            .iter()
            .filter(|record| record.identity.local_identity == r.local.identity)
            .all(|record| {
                let old = record.baseline.local.as_ref();
                old.is_some_and(|old| crate::evidence::recycled(&r.local, old))
            })
    }
    /// A changed path requires a unique persisted incarnation, complete coverage and no hardlink alias.
    fn validate_relocation(
        &self,
        r: &ExecuteOperationRequest,
        stored: &InventorySnapshot,
    ) -> Result<(), OperatorError> {
        use crate::detectors::{verify_local_scope, LocalVerification};
        use std::os::unix::fs::MetadataExt;
        // The document portal tells no birth time. Its inode still follows a file or folder that is
        // renamed or moved, and the content is checked again below.
        if !matches!(&r.local.identity, Evidence::Known(i)
            if i.birth_ns.is_some() || self.config.verified_portal_root)
            || r.local.identity != stored.identity.local_identity
        {
            return Err(filesystem::stale());
        }
        self.filesystem.check(&r.local)?;
        let path = r.local.path.as_deref().ok_or_else(filesystem::stale)?;
        if r.local.kind == Evidence::Known(FileKind::Regular)
            && self
                .filesystem
                .read(path)?
                .metadata()
                .map_err(filesystem::error)?
                .nlink()
                != 1
        {
            return Err(filesystem::stale());
        }
        let entries = activity::measured(Phase::VerifyLocalScope, State::Running, || {
            verify_local_scope(
                self.config.local_root.clone(),
                self.config.sync_root_id.clone(),
                &self.config.provider_id,
                self.config.hidden.clone(),
                LocalVerification::ExpandLimit,
            )
            .map_err(|_| filesystem::stale())
        })?;
        if entries
            .values()
            .filter(|e| e.identity == r.local.identity)
            .count()
            != 1
            || stored
                .local_path
                .as_ref()
                .is_some_and(|old| entries.contains_key(old))
        {
            return Err(filesystem::stale());
        }
        Ok(())
    }
    /// A file saved by replacement and moved has neither the identity nor the path of its item.
    /// It stands for the item only while nothing else does: the confirmed file and its path are
    /// gone, the remote item is unchanged and the new file is alone.
    fn validate_resettled(
        &self,
        r: &ExecuteOperationRequest,
        stored: &InventorySnapshot,
    ) -> Result<(), OperatorError> {
        use crate::detectors::{verify_local_scope, LocalVerification};
        use std::os::unix::fs::MetadataExt;
        let baseline = &stored.baseline;
        let (Some(old_local), Some(old_remote), Some(old_path), Some(path)) = (
            &baseline.local,
            &baseline.remote,
            &stored.local_path,
            &r.local.path,
        ) else {
            return Err(filesystem::stale());
        };
        if !matches!(
            r.operation.action,
            OperationAction::UpdateRemoteContent
                | OperationAction::ConfirmBaseline
                | OperationAction::MoveRemote
                | OperationAction::RenameRemote
        ) && r.operation.conflict_id.is_none()
            || baseline.state != BaselineState::Synced
            || old_local.path.as_ref() != Some(old_path)
            || old_local.kind != Evidence::Known(FileKind::Regular)
            || r.local.kind != Evidence::Known(FileKind::Regular)
            || !(crate::evidence::unchanged_binary(&r.remote, old_remote)
                || r.operation.conflict_id.is_some())
        {
            return Err(filesystem::stale());
        }
        self.filesystem.check(&r.local)?;
        let links = self.filesystem.read(path)?.metadata();
        if links.map_err(filesystem::error)?.nlink() != 1 {
            return Err(filesystem::stale());
        }
        let entries = activity::measured(Phase::VerifyLocalScope, State::Running, || {
            verify_local_scope(
                self.config.local_root.clone(),
                self.config.sync_root_id.clone(),
                &self.config.provider_id,
                self.config.hidden.clone(),
                LocalVerification::ExpandLimit,
            )
            .map_err(|_| filesystem::stale())
        })?;
        let alone = entries
            .values()
            .filter(|entry| entry.identity == r.local.identity)
            .count()
            == 1;
        if entries.contains_key(old_path)
            || entries.values().any(|entry| still_of(stored, entry))
            || !alone
        {
            return Err(filesystem::stale());
        }
        Ok(())
    }
    /// A descriptor acts for an item only in the scope it was written for, or after the
    /// confirmed baseline adopted it. Adoption itself needs a proven former connection.
    fn validate_descriptor(
        &self,
        r: &ExecuteOperationRequest,
        baseline: Option<&Baseline>,
    ) -> Result<(), OperatorError> {
        use crate::placeholder::{self, LocalRepresentation};
        let native = crate::projections::workspace(&r.remote)
            && r.local.state == FileState::Present
            && r.operation.action != OperationAction::UpdateLocalContent;
        let descriptor = placeholder::descriptor(&r.local);
        let confirms = matches!(
            r.operation.action,
            OperationAction::Adopt | OperationAction::ConfirmBaseline
        ) && r.local.state == FileState::Present
            && descriptor.is_some();
        if !native && !confirms && r.operation.action != OperationAction::Materialize {
            return Ok(());
        }
        let descriptor = descriptor.ok_or_else(filesystem::stale)?;
        let expected = if native {
            let Evidence::Known(mime) = &r.remote.mime_type else {
                return Err(filesystem::stale());
            };
            crate::providers::native::reference(&r.identity, mime)
        } else {
            placeholder::for_item(&r.identity, &self.config.provider_id)
        }
        .ok_or_else(filesystem::stale)?;
        let native_descriptor = matches!(
            r.local.representation,
            Evidence::Known(LocalRepresentation::NativeReference(_))
        );
        let former = r.operation.action == OperationAction::Adopt
            && self
                .config
                .former
                .as_ref()
                .is_some_and(|former| former.wrote(descriptor))
            && placeholder::same_item(descriptor, &expected);
        if native_descriptor != native
            || !(former || placeholder::describes(descriptor, &expected, baseline))
        {
            return Err(filesystem::stale());
        }
        Ok(())
    }
    fn validate(
        &self,
        r: &ExecuteOperationRequest,
        context: Option<&ActivityContext>,
    ) -> Result<(), OperatorError> {
        let op = &r.operation;
        if !super::preferences::allowed_operation(self.config.preferences, op) {
            return Err(OperatorError::new(OperatorErrorKind::UnsupportedOperation));
        }
        if matches!(
            op.action,
            OperationAction::Upload | OperationAction::UpdateRemoteContent
        ) && r.local.representation
            != Evidence::Known(crate::placeholder::LocalRepresentation::Content)
        {
            return Err(OperatorError::new(OperatorErrorKind::UnsupportedOperation));
        }
        if op.action == OperationAction::Materialize {
            if !matches!(
                r.local.representation,
                Evidence::Known(crate::placeholder::LocalRepresentation::Placeholder(_))
            ) {
                return Err(filesystem::stale());
            }
            self.filesystem
                .check_absent(&Filesystem::materialization_target(op)?)?;
        }
        self.filesystem.validate_root()?;
        if r.identity.account_id != self.config.account_id
            || r.identity.sync_root_id != self.config.sync_root_id
            || r.identity.item_id.as_ref() != Some(&op.item_ref)
            || r.execution_id.0.is_empty()
            || op.step == 0
            || op.remote_id != r.identity.remote_id
            || r.remote.id != op.remote_id
            || op
                .remote_id
                .as_ref()
                .is_some_and(|id| id == &self.config.remote_root_id)
            || op
                .depends_on
                .iter()
                .any(|s| *s >= op.step || !r.completed_steps.contains(s))
        {
            return Err(filesystem::invalid());
        }
        if r.local.state == FileState::Present
            && (!matches!(
                r.local.kind,
                Evidence::Known(FileKind::Regular | FileKind::Directory)
            ) || !matches!(&r.local.name,Evidence::Known(name) if crate::projections::valid_name(name)))
        {
            return Err(OperatorError::new(OperatorErrorKind::UnsupportedOperation));
        }
        // An unstorable remote name is only ever registered and repaired on the provider,
        // never projected, while nothing exists for it on this computer.
        let repairs_remote_name = r.local.state != FileState::Present
            && op.local_path.is_none()
            && match op.action {
                OperationAction::RegisterIdentity => true,
                OperationAction::RenameRemote => op
                    .name
                    .as_deref()
                    .is_some_and(crate::projections::valid_name),
                _ => false,
            };
        if r.remote.state == FileState::Present
            && !repairs_remote_name
            && !matches!(&r.remote.name,Evidence::Known(name) if crate::projections::valid_name(name))
        {
            return Err(OperatorError::new(OperatorErrorKind::UnsupportedOperation));
        }
        if matches!(
            op.action,
            OperationAction::TrashRemote | OperationAction::RemoveLocal
        ) && !self.config.trash_propagation_authorized
        {
            return Err(filesystem::stale());
        }
        let pre = op.preconditions.as_ref().ok_or_else(filesystem::stale)?;
        if !matches!(
            pre.local_unchanged,
            Evidence::Known(true) | Evidence::NotApplicable
        ) || !matches!(
            pre.remote_unchanged,
            Evidence::Known(true) | Evidence::NotApplicable
        ) || !matches!(
            pre.destination_free,
            Evidence::Known(true) | Evidence::NotApplicable
        ) {
            return Err(filesystem::stale());
        }
        if let Some(version) = pre.observed_remote_version {
            if op.remote_id.is_some() && r.remote.version != Evidence::Known(version) {
                return Err(filesystem::stale());
            }
        }
        if pre.local_unchanged == Evidence::Known(true)
            && !matches!(r.local.state, FileState::Present | FileState::Absent)
        {
            return Err(filesystem::stale());
        }
        if let Some(path) = &op.local_path {
            if op.action == OperationAction::TrashRemote {
                self.filesystem.check_absent(path)?;
            } else if op.action == OperationAction::ConfirmBaseline
                && r.local.state == FileState::Absent
                && r.remote.state == FileState::Absent
            {
                // The folder may be gone too, and another item may use the name.
            } else {
                self.filesystem.entry(path)?;
            }
        }
        if r.local.state == FileState::Present && op.local_path != r.local.path {
            return Err(filesystem::invalid());
        }
        if let Evidence::Known(mime) = &r.remote.mime_type {
            match crate::providers::kind(mime) {
                crate::providers::RemoteKind::NativeDocument => {
                    if !matches!(
                        op.action,
                        OperationAction::RegisterIdentity
                            | OperationAction::CreateLocalShortcut
                            // Gives the place of a file that became a document to its reference.
                            | OperationAction::UpdateLocalContent
                            | OperationAction::RenameLocal
                            | OperationAction::MoveLocal
                            | OperationAction::RenameRemote
                            | OperationAction::MoveRemote
                            | OperationAction::TrashRemote
                            | OperationAction::RestoreRemote
                            | OperationAction::RemoveLocal
                            | OperationAction::ConfirmBaseline
                            | OperationAction::Adopt
                    ) {
                        return Err(filesystem::stale());
                    }
                    if r.local.state == FileState::Present
                        && op.action != OperationAction::UpdateLocalContent
                        && !r
                            .remote
                            .id
                            .as_ref()
                            .is_some_and(|id| crate::projections::content_matches(&r.local, id))
                    {
                        return Err(filesystem::stale());
                    }
                }
                crate::providers::RemoteKind::RemoteShortcut
                | crate::providers::RemoteKind::Unsupported => {
                    return Err(OperatorError::new(OperatorErrorKind::UnsupportedOperation))
                }
                _ => {}
            }
        }
        // A second unresolved execution must be recovered before any new mutation.
        let lookup = self.inventory.lookup_with_context(
            InventoryLookup {
                account_id: r.identity.account_id.clone(),
                sync_root_id: r.identity.sync_root_id.clone(),
                item_id: r.identity.item_id.clone(),
                remote_id: None,
                local_identity: Evidence::NotCollected,
                local_path: None,
            },
            context,
        );
        self.validate_descriptor(
            r,
            lookup.snapshot.as_ref().map(|snapshot| &snapshot.baseline),
        )?;
        match lookup.status {
            InventoryLookupStatus::Found => {
                let snapshot = lookup.snapshot.ok_or_else(filesystem::stale)?;
                if matches!(
                    op.action,
                    OperationAction::TrashRemote | OperationAction::RemoveLocal
                ) {
                    self.validate_trash(r, &snapshot, context)?;
                }
                if crate::projections::workspace(&r.remote)
                    && r.local.state == FileState::Present
                    && snapshot.baseline.projection != Some(ProjectionKind::NativeDocumentShortcut)
                    && !(op.action == OperationAction::UpdateLocalContent
                        && crate::evidence::became_document(&r.remote, &snapshot.baseline)
                        && snapshot.baseline.local.as_ref().is_some_and(|confirmed| {
                            crate::evidence::trash_local_matches(&r.local, confirmed)
                        }))
                {
                    return Err(filesystem::stale());
                }
                if snapshot.baseline.projection == Some(ProjectionKind::NativeDocumentShortcut)
                    && !crate::projections::workspace(&r.remote)
                {
                    return Err(filesystem::stale());
                }

                if op.deletion_refusal.is_some() || op.action == OperationAction::RestoreRemote {
                    self.validate_restoration(r, &snapshot, context)?;
                }
                self.validate_consent(r, &snapshot)?;
                let relocated =
                    r.local.state == FileState::Present && snapshot.local_path != r.local.path;
                let replaced = matches!(r.local.identity, Evidence::Known(_))
                    && snapshot.identity.local_identity != r.local.identity;
                if relocated && replaced {
                    self.validate_resettled(r, &snapshot)?;
                } else if relocated {
                    self.validate_relocation(r, &snapshot)?;
                } else if replaced {
                    self.validate_replacement(r, &snapshot)?;
                }
                if (snapshot.identity.remote_id != r.identity.remote_id
                    && !(op.action == OperationAction::Adopt
                        && snapshot.identity.remote_id.is_none()))
                    || (op.action == OperationAction::ConfirmBaseline
                        && snapshot.baseline.state != BaselineState::Synced
                        && op.conflict_id.is_none())
                    || (op.action == OperationAction::Adopt
                        && matches!(snapshot.identity.local_identity, Evidence::Known(_))
                        && snapshot.identity.local_identity != r.identity.local_identity)
                    || r.expected_revision != Some(snapshot.revision)
                    || snapshot.pending_operations.iter().any(|p| {
                        p.id == r.execution_id
                            || matches!(
                                p.state,
                                OperationState::Pending
                                    | OperationState::Running
                                    | OperationState::AppliedUnconfirmed
                            )
                    })
                {
                    return Err(filesystem::stale());
                }
            }
            InventoryLookupStatus::NotFound if r.expected_revision == Some(0) => {
                if matches!(
                    op.action,
                    OperationAction::TrashRemote | OperationAction::RemoveLocal
                ) {
                    return Err(filesystem::stale());
                }
                if matches!(
                    op.action,
                    OperationAction::RegisterIdentity | OperationAction::Adopt
                ) {
                    let known = |local_identity| {
                        self.inventory.lookup_with_context(
                            InventoryLookup {
                                account_id: r.identity.account_id.clone(),
                                sync_root_id: r.identity.sync_root_id.clone(),
                                item_id: None,
                                remote_id: r.identity.remote_id.clone(),
                                local_path: if r.local.state == FileState::Present {
                                    r.local.path.clone()
                                } else {
                                    None
                                },
                                local_identity,
                            },
                            context,
                        )
                    };
                    let identity = if r.local.state == FileState::Present {
                        r.local.identity.clone()
                    } else {
                        Evidence::NotCollected
                    };
                    if known(identity).status != InventoryLookupStatus::NotFound
                        && !(self.names_former_files(r)
                            && known(Evidence::NotCollected).status
                                == InventoryLookupStatus::NotFound)
                    {
                        return Err(filesystem::stale());
                    }
                }
            }
            _ => return Err(filesystem::stale()),
        }
        Ok(())
    }
}
impl Operator for PersistingOperator {
    fn record_conflict<'a>(
        &'a self,
        file: &'a crate::detectors::File,
        reason: String,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), OperatorError>> + Send + 'a>>
    {
        Box::pin(async move {
            let mut span = if file.identity.account_id == self.config.account_id
                && file.identity.sync_root_id == self.config.sync_root_id
            {
                Span::execution(
                    &self.config,
                    Kind::RecordConflict,
                    None,
                    file.identity.item_id.as_ref(),
                    Phase::Receive,
                )
            } else {
                Span::default()
            };
            let result = span
                .within(async {
                    span.phase(Phase::Acquire, State::Waiting(Wait::OperatorGate));
                    let _guard = self.gate.read().await;
                    span.phase(Phase::RecordConflict, State::Running);
                    self.record_conflict(file, reason)
                })
                .await;
            span.result(&result);
            result
        })
    }
    fn forget<'a>(
        &'a self,
        item: &'a crate::synchronization::SynchronizationItem,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<Vec<ItemId>, crate::SynchronizationErrorKind>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            let _guard = self.gate.read().await;
            self.forget_records(item)
        })
    }
    fn depart<'a>(
        &'a self,
        file: &'a crate::detectors::File,
        guard: crate::orchestrator::observations::Guard,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Vec<ItemId>, OperatorError>> + Send + 'a>,
    > {
        Box::pin(async move {
            let _guard = self.gate.read().await;
            self.take_departed(file, guard)
        })
    }
    fn follow_files<'a>(
        &'a self,
        file: &'a crate::detectors::File,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), OperatorError>> + Send + 'a>>
    {
        Box::pin(async move {
            let _guard = self.gate.read().await;
            self.follow_traded_files(file)
        })
    }
    fn end_deleted<'a>(
        &'a self,
        file: &'a crate::detectors::File,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Vec<ItemId>, OperatorError>> + Send + 'a>,
    > {
        Box::pin(async move {
            let _guard = self.gate.read().await;
            self.end_deleted_record(file)
        })
    }
    fn recover_with<'a>(
        &'a self,
        checking: interfaces::RecoveryObserver<'a>,
    ) -> interfaces::RecoveryFuture<'a> {
        self.recover_future(checking)
    }
    fn execute_controlled<'a>(
        &'a self,
        r: ExecuteOperationRequest,
        guard: crate::orchestrator::observations::Guard,
    ) -> OperationFuture<'a> {
        Box::pin(async move {
            let same_scope = r.identity.account_id == self.config.account_id
                && r.identity.sync_root_id == self.config.sync_root_id
                && r.identity.item_id.as_ref() == Some(&r.operation.item_ref);
            let mut span = if same_scope {
                Span::execution(
                    &self.config,
                    Kind::Execute(r.operation.action),
                    Some(&r.execution_id),
                    Some(&r.operation.item_ref),
                    Phase::Receive,
                )
            } else {
                Span::default()
            };
            let result = span
                .within(self.execute_observed_controlled(r, &span, Some(guard)))
                .await;
            span.finish(match result.status {
                OperationResultStatus::Succeeded => Outcome::Complete,
                OperationResultStatus::Unconfirmed => Outcome::Unconfirmed,
                _ => Outcome::Failed,
            });
            result
        })
    }
    fn execute<'a>(&'a self, r: ExecuteOperationRequest) -> OperationFuture<'a> {
        Box::pin(async move {
            let same_scope = r.identity.account_id == self.config.account_id
                && r.identity.sync_root_id == self.config.sync_root_id
                && r.identity.item_id.as_ref() == Some(&r.operation.item_ref);
            let mut span = if same_scope {
                Span::execution(
                    &self.config,
                    Kind::Execute(r.operation.action),
                    Some(&r.execution_id),
                    Some(&r.operation.item_ref),
                    Phase::Receive,
                )
            } else {
                Span::default()
            };
            let result = span.within(self.execute_observed(r, &span)).await;
            span.finish(match result.status {
                OperationResultStatus::Succeeded => Outcome::Complete,
                OperationResultStatus::Failed => Outcome::Failed,
                OperationResultStatus::Unconfirmed => Outcome::Unconfirmed,
                OperationResultStatus::Skipped => Outcome::Skipped,
            });
            result
        })
    }
}

/// Why nothing was recorded, and so nothing was done. A plan made before another execution of the
/// same item ended names a revision that is no longer the current one.
fn unrecorded(receipt: &InventoryWriteResult, expected: Option<u64>) -> OperatorError {
    let outdated = receipt.status == WriteStatus::RevisionConflict && receipt.revision != expected;
    OperatorError::new(if outdated {
        OperatorErrorKind::ObservationInvalidated
    } else {
        OperatorErrorKind::Unavailable
    })
}

impl PersistingOperator {
    async fn execute_observed(&self, r: ExecuteOperationRequest, span: &Span) -> OperationResult {
        self.execute_observed_controlled(r, span, None).await
    }
    async fn execute_observed_controlled(
        &self,
        r: ExecuteOperationRequest,
        span: &Span,
        guard: Option<crate::orchestrator::observations::Guard>,
    ) -> OperationResult {
        span.phase(Phase::Acquire, State::Waiting(Wait::OperatorGate));
        let _guard = self.gate.read().await;
        let revalidation = r.operation.action == OperationAction::ConfirmBaseline;
        if !revalidation {
            *self.portal_scope.lock().unwrap() = None;
        }
        let _discard = (!revalidation).then(|| PortalScopeDiscard(&self.portal_scope));
        let mut result = OperationResult {
            operation_id: r.execution_id.clone(),
            item_id: r.operation.item_ref.clone(),
            action: r.operation.action,
            status: OperationResultStatus::Skipped,
            effect: None,
            completed_at: None,
            error: None,
            inventory_write: None,
        };
        span.phase(Phase::Acquire, State::Waiting(Wait::Inventory));
        let inventory_context = span.activity_context();
        let _lease = match self
            .inventory
            .execution_lease_with_context(inventory_context.as_ref())
        {
            Ok(lease) => lease,
            Err(_) => {
                result.error = Some(OperatorError::new(OperatorErrorKind::Unavailable).failure());
                return result;
            }
        };
        if guard.as_ref().is_some_and(|guard| !guard.current()) {
            result.status = OperationResultStatus::Failed;
            result.error =
                Some(OperatorError::new(OperatorErrorKind::ObservationInvalidated).failure());
            return result;
        }
        span.phase(Phase::Validate, State::Running);
        let inventory_context = span.activity_context();
        if let Err(error) = self.validate(&r, inventory_context.as_ref()) {
            result.error = Some(error.failure());
            return result;
        }
        if matches!(
            r.operation.action,
            OperationAction::RegisterIdentity
                | OperationAction::Adopt
                | OperationAction::ConfirmBaseline
        ) {
            span.phase(Phase::VerifyEffect, State::Running);
            return self.metadata(&r, result, span, guard.as_ref()).await;
        }
        span.phase(Phase::Prepare, State::Running);
        let record = match self
            .prepare_with_context(&r, inventory_context.as_ref())
            .await
        {
            Ok(record) => record,
            Err(error) => {
                result.error = Some(error.failure());
                return result;
            }
        };
        let mut pending = PendingOperation {
            id: r.execution_id.clone(),
            item_id: r.operation.item_ref.clone(),
            action: r.operation.action,
            state: OperationState::Pending,
            remote_id: record
                .reserved_remote_id
                .clone()
                .or_else(|| r.operation.remote_id.clone()),
            applied_effect: None,
            idempotency_key: Some(r.execution_id.0.clone()),
            recovery: Some(Box::new(record.clone())),
            recovery_diagnostic: None,
            created_at: now(),
            updated_at: now(),
        };
        span.phase(Phase::RecordIntent, State::Running);
        let receipt = self.write(
            &r,
            r.expected_revision,
            PersistedEffect::Pending(pending.clone()),
        );
        result.inventory_write = Some(receipt.clone());
        if receipt.status != WriteStatus::Written {
            result.error = Some(unrecorded(&receipt, r.expected_revision).failure());
            return result;
        }
        pending.state = OperationState::Running;
        let receipt = self.write(&r, receipt.revision, PersistedEffect::Pending(pending));
        result.inventory_write = Some(receipt.clone());
        if receipt.status != WriteStatus::Written {
            result.error = Some(OperatorError::new(OperatorErrorKind::Unavailable).failure());
            return result;
        }
        let journal = Journal::new(
            self.inventory.clone(),
            r.clone(),
            receipt.revision.unwrap(),
            record,
        )
        .controlled(guard);
        span.phase(Phase::Dispatch, State::Running);
        span.effect(Effect::Uncertain, false);
        let effect = self
            .remote
            .execute(&self.config, &r, &self.filesystem, Some(&journal))
            .await;
        let (persisted, status, observed) = match effect {
            Ok(effect) => {
                result.effect = Some(effect.clone());
                (
                    PersistedEffect::OperationApplied(effect.clone()),
                    if effect.verified {
                        OperationResultStatus::Succeeded
                    } else {
                        OperationResultStatus::Unconfirmed
                    },
                    if effect.verified {
                        Effect::Verified
                    } else {
                        Effect::Applied
                    },
                )
            }
            Err(error) => {
                result.error = Some(error.failure());
                if error.effect == ExecutionEffect::NotApplied {
                    (
                        if error.code == OperatorErrorKind::ObservationInvalidated {
                            PersistedEffect::RecoveryObserved {
                                outcome: ExecutionEffect::NotApplied,
                                issue: Some(
                                    if journal::ExecutionJournal::observation_guard(&journal)
                                        .is_some_and(|guard| guard.cancelled())
                                    {
                                        RecoveryIssue::Cancelled
                                    } else {
                                        RecoveryIssue::SourceChanged
                                    },
                                ),
                                effect: None,
                            }
                        } else {
                            PersistedEffect::OperationFailed
                        },
                        OperationResultStatus::Failed,
                        Effect::NotApplied,
                    )
                } else {
                    let effect = AppliedEffect {
                        local: None,
                        remote: None,
                        remote_id: r.operation.remote_id.clone(),
                        verified: false,
                    };
                    result.effect = Some(effect.clone());
                    (
                        PersistedEffect::OperationApplied(effect),
                        OperationResultStatus::Unconfirmed,
                        Effect::Uncertain,
                    )
                }
            }
        };
        span.effect(observed, false);
        let mut recorded = r.clone();
        if let Some(effect) = result.effect.as_ref().filter(|effect| effect.verified) {
            if let Some(local) = &effect.local {
                if matches!(local.identity, Evidence::Known(_)) {
                    recorded.identity.local_identity = local.identity.clone();
                }
            }
            if recorded.identity.remote_id.is_some() {
                recorded.identity.remote_id.clone_from(&effect.remote_id);
            }
        }
        // Replacement can change the inode, and a recreated remote folder its identity; subsequent
        // confirmation must not restore the pre-execution identity over the verified effect's.
        span.phase(Phase::PersistEffect, State::Running);
        let mut receipt = self.write(&recorded, journal.revision(), persisted);
        span.effect(
            observed,
            observed != Effect::NotApplied && receipt.status == WriteStatus::Written,
        );
        if receipt.status == WriteStatus::Written && status == OperationResultStatus::Succeeded {
            span.phase(Phase::Confirm, State::Running);
            let inventory_context = span.activity_context();
            let confirmed = match result.effect.as_ref().and_then(|e| {
                let check = ParentCheck::after(r.operation.action);
                self.convergence_with_context(e, check, inventory_context.as_ref())
            }) {
                Some((baseline, parent)) => PersistedEffect::BaselineConfirmed { baseline, parent },
                None => PersistedEffect::OperationConfirmed,
            };
            receipt = self.write(&recorded, receipt.revision, confirmed);
        }
        result.status = if receipt.status == WriteStatus::Written {
            status
        } else {
            OperationResultStatus::Unconfirmed
        };
        if receipt.status != WriteStatus::Written {
            result.error = Some(
                OperatorError::new(OperatorErrorKind::Unavailable)
                    .uncertain()
                    .failure(),
            );
        }
        span.receipt(receipt.status);
        result.inventory_write = Some(receipt);
        result.completed_at = Some(now());
        result
    }
}
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(super) async fn test_response(
    request: &ExecuteOperationRequest,
    work: impl std::future::Future<Output = ()>,
    persist: impl std::future::Future<Output = ()>,
) {
    activity::test_response(request, work, persist).await;
}

/// Resolve where an activation leads only after checking the current descriptor through anchored filesystem I/O.
pub(crate) fn native_reference_destination(
    config: &super::OrchestratorConfig,
    file: &crate::detectors::File,
) -> Result<crate::providers::native::Destination, OperatorError> {
    use crate::placeholder::{ContentSource, LocalRepresentation};
    if file.identity.account_id != config.roots.account_id
        || file.identity.sync_root_id != config.sync_root_id
        || file.inventory_lookup != InventoryLookupStatus::Found
        || file.environment.projection_issue.is_some()
        || file.identity.local_identity != file.local.identity
        || file.baseline.projection != Some(ProjectionKind::NativeDocumentShortcut)
        || !file
            .baseline
            .local
            .as_ref()
            .is_some_and(|old| old.identity == file.local.identity)
        || file.pending_operations.iter().any(|op| {
            matches!(
                op.state,
                OperationState::Pending
                    | OperationState::Running
                    | OperationState::AppliedUnconfirmed
            )
        })
    {
        return Err(filesystem::stale());
    }
    let fs = Filesystem::open(&config.roots.local_root)?.hashing(
        crate::providers::ContentStrategy::for_provider(&config.provider_id)
            .ok_or_else(filesystem::invalid)?,
    );
    if config.expected_root_identity.as_ref() != Some(&fs.root_identity()?) {
        return Err(filesystem::stale());
    }
    let local = fs.check(&file.local)?;
    let Evidence::Known(LocalRepresentation::NativeReference(descriptor)) = &local.representation
    else {
        return Err(filesystem::invalid());
    };
    let ContentSource::OpenRemote { mime_type } = descriptor.source() else {
        return Err(filesystem::invalid());
    };
    let expected = crate::providers::native::reference(&file.identity, mime_type)
        .ok_or_else(filesystem::stale)?;
    if !crate::placeholder::describes(descriptor, &expected, Some(&file.baseline))
        || config.provider_id != descriptor.identity().provider_id
        || !crate::projections::content_matches(&local, &descriptor.identity().remote_id)
        || !matches!(&file.baseline.remote, Some(remote) if remote.id.as_ref() == Some(&descriptor.identity().remote_id) && remote.mime_type == Evidence::Known(mime_type.clone()))
        || crate::providers::native::logical_name(
            match &local.name {
                Evidence::Known(name) => name,
                _ => return Err(filesystem::stale()),
            },
            mime_type,
        )
        .is_none()
        || file.remote.state == FileState::Absent
        || matches!(&file.remote.mime_type, Evidence::Known(current) if current != mime_type)
        || file.remote.trashed == Evidence::Known(true)
    {
        return Err(filesystem::stale());
    }
    let identity = descriptor.identity();
    crate::providers::native::destination(&identity.provider_id, &identity.remote_id, mime_type)
        .ok_or_else(filesystem::invalid)
}
