//! Admission policy for the first remote pass. This module never decides file effects.
//!
//! Both sources keep observing. Independent local-only work waits, while known remote identities,
//! correspondence collisions and ancestors required by moved items reach the ordinary Analyzer.
//! Completion means that a complete remote cohort has been assessed with current evidence; a
//! terminal attention condition releases independent local work without asserting convergence.
//! The durable scope fact is bound to the actual root incarnation. Missing facts start a pass;
//! historical item baselines are neither converted nor used to guess scope completion.
//! Deferred identities are reconstructed from fresh captures after a new epoch, including restart.
use super::*;
use crate::models::{LocalIdentity, RemoteId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Remote,
    Reconcile(u64),
    Normal,
}
/// Deferred entries are identities, not replayable events. Fresh captures reconstruct work.
pub(super) struct InitialSync {
    pub(super) phase: Phase,
    inventory: Option<Arc<Inventory>>,
    root: Option<(crate::models::SyncRootId, LocalIdentity)>,
    cohort: BTreeSet<RemoteId>,
    paths: BTreeMap<RemoteId, crate::models::Path>,
    pub(super) persistence_failed: bool,
    /// Identities assessed with current evidence, and the epoch that was current then.
    settled: BTreeMap<RemoteId, u64>,
    /// Identities whose latest analysis or executed plan left no further work. Unlike `settled`, a
    /// redelivery from an older capture does not discard them: every confirmed operation
    /// starts a new epoch, so during a first pass almost every assessment is stale and
    /// counting only `settled` made the reported progress fall back to zero.
    checked: BTreeSet<RemoteId>,
    sealed: bool,
    pub(super) deferred: BTreeSet<SynchronizationItem>,
}
impl Default for InitialSync {
    fn default() -> Self {
        Self {
            phase: Phase::Normal,
            inventory: None,
            root: None,
            cohort: BTreeSet::new(),
            paths: BTreeMap::new(),
            persistence_failed: false,
            settled: BTreeMap::new(),
            checked: BTreeSet::new(),
            sealed: false,
            deferred: BTreeSet::new(),
        }
    }
}
impl InitialSync {
    pub(super) fn open(
        inventory: Arc<Inventory>,
        config: &OrchestratorConfig,
    ) -> Result<Self, SynchronizationErrorKind> {
        let identity = config
            .expected_root_identity
            .clone()
            .ok_or(SynchronizationErrorKind::InvalidConfiguration)?;
        let completed = inventory
            .initial_scope(&config.sync_root_id, &identity, false)
            .map_err(|_| SynchronizationErrorKind::InventoryUnavailable)?;
        Ok(Self {
            phase: if completed {
                Phase::Normal
            } else {
                Phase::Remote
            },
            inventory: Some(inventory),
            root: Some((config.sync_root_id.clone(), identity)),
            ..Self::default()
        })
    }
    pub(super) fn admit(&mut self, file: &File, item: &SynchronizationItem) -> bool {
        if self.phase != Phase::Remote {
            return true;
        }
        if let Some(id) = file.identity.remote_id.as_ref().or(file.remote.id.as_ref()) {
            if let Some(path) = &file.local.path {
                self.paths.insert(id.clone(), path.clone());
            }
            if !self.sealed {
                self.cohort.insert(id.clone());
            }
            return true;
        }
        // Initial collisions and uncertain correspondence must reach ordinary analysis.
        if file.local.kind == Evidence::Known(crate::models::FileKind::Directory)
            && file.local.path.as_ref().is_some_and(|path| {
                self.paths
                    .values()
                    .any(|p| p != path && p.starts_with(path))
            })
        {
            return true;
        }
        if !file.association_candidates.is_empty() {
            return true;
        }
        self.deferred.insert(key(item));
        false
    }
    pub(super) fn assessed(
        &mut self,
        file: &File,
        outcome: &ProcessingOutcome,
        epoch: u64,
        blockers: &super::item_map::ItemMap<(SynchronizationItem, SynchronizationIssue)>,
    ) {
        if self.phase != Phase::Remote {
            return;
        }
        let Some(id) = file.identity.remote_id.as_ref().or(file.remote.id.as_ref()) else {
            return;
        };
        let terminal = matches!(
            outcome.decision,
            DecisionStatus::NoOp
                | DecisionStatus::Conflict
                | DecisionStatus::Unsupported
                | DecisionStatus::InvalidInput
                | DecisionStatus::Adopt
        ) || blockers.with_remote(id).any(|(_, issue)| {
            (issue.kind == SynchronizationIssueKind::OperationFailed && !issue.retryable)
                || matches!(
                    issue.kind,
                    SynchronizationIssueKind::RecoveryRequired
                        | SynchronizationIssueKind::TrashRecoveryRequired
                        | SynchronizationIssueKind::Unsupported(_)
                        | SynchronizationIssueKind::DeletionConfirmation
                        | SynchronizationIssueKind::AdoptionRequired
                        | SynchronizationIssueKind::TrashRefused
                )
        });
        let blocked = outcome.decision == DecisionStatus::Defer
            && file.observations.local_coverage == ObservationCoverage::Complete
            && file.observations.remote_coverage == ObservationCoverage::Complete
            && !file.pending_operations.iter().any(|p| {
                matches!(
                    p.state,
                    crate::inventory::models::OperationState::Pending
                        | crate::inventory::models::OperationState::Running
                        | crate::inventory::models::OperationState::AppliedUnconfirmed
                )
            })
            && blockers.with_remote(id).any(|(_, issue)| {
                matches!(
                    issue.kind,
                    SynchronizationIssueKind::Deferred | SynchronizationIssueKind::TrashRefused
                )
            });
        let done = terminal || blocked;
        // An association still to be executed is not finished work for the user, and a
        // reconnected account can queue thousands. An association that needs a decision
        // has no plan and is reported by its blocker.
        let queued = outcome.decision == DecisionStatus::Adopt
            && !outcome
                .results
                .iter()
                .any(|result| result.status == OperationResultStatus::Succeeded)
            && !blockers
                .with_remote(id)
                .any(|(_, issue)| issue.kind == SynchronizationIssueKind::AdoptionRequired);
        if queued {
            self.checked.remove(id);
        } else if done {
            self.checked.insert(id.clone());
        } else if outcome.decision != DecisionStatus::Defer {
            // New work was planned for it; a plain deferral carries no new verdict.
            self.checked.remove(id);
        }
        let current = matches!((file.observations.local_epoch, file.observations.remote_epoch),
            (Some(local), Some(remote)) if local >= epoch && remote >= epoch);
        // Each source delivers on its own, so a File assembled before the other source's
        // newest round can be assessed after that round already settled the item. It carries
        // nothing newer, and since unchanged reads are not delivered again, nothing would
        // settle the item once more: the pass would never complete.
        let superseded = !current
            && (done || outcome.decision == DecisionStatus::Defer)
            && self.settled.get(id) == Some(&epoch);
        if done && current {
            self.settled.insert(id.clone(), epoch);
        } else if !superseded {
            self.settled.remove(id);
        }
    }
    pub(super) fn seal(&mut self, source: Source, complete: bool) {
        if source == Source::Remote && complete {
            self.sealed = true;
        }
    }
    /// Remote identities found so far whose latest analysis left nothing to do. The total
    /// is final only once the remote listing is complete. Completion still requires every
    /// identity to be settled with current evidence.
    pub(super) fn progress(&self) -> Option<crate::sync_view::InitialProgress> {
        (self.phase == Phase::Remote).then(|| crate::sync_view::InitialProgress {
            assessed: self.cohort.intersection(&self.checked).count() as u64,
            total: self.cohort.len() as u64,
            listing_complete: self.sealed,
        })
    }
    pub(super) fn ready(&self) -> bool {
        self.phase == Phase::Remote
            && self.sealed
            && self.cohort.iter().all(|id| self.settled.contains_key(id))
    }
    pub(super) fn complete(&mut self, epoch: u64) -> Result<BTreeSet<SynchronizationItem>, ()> {
        if let (Some(inventory), Some((root, identity))) = (&self.inventory, &self.root) {
            inventory
                .initial_scope(root, identity, true)
                .map_err(|_| ())?;
        }
        self.phase = Phase::Reconcile(epoch);
        // The cohort and its assessments only serve the Remote phase, which never
        // returns in this session; release them instead of keeping them for its rest.
        self.cohort = BTreeSet::new();
        self.paths = BTreeMap::new();
        self.settled = BTreeMap::new();
        self.checked = BTreeSet::new();
        Ok(std::mem::take(&mut self.deferred))
    }
    pub(super) fn observed(&mut self, epoch: u64) {
        if matches!(self.phase, Phase::Reconcile(required) if epoch >= required) {
            self.phase = Phase::Normal;
        }
    }
}

#[cfg(test)]
mod progress_tests {
    use super::*;

    #[test]
    fn progress_counts_assessed_members_of_the_remote_cohort() {
        let mut sync = InitialSync::default();
        assert_eq!(sync.progress(), None);
        sync.phase = Phase::Remote;
        sync.cohort = ["a", "b", "c"].map(|id| RemoteId(id.into())).into();
        // An identity outside the cohort never counts as progress.
        sync.checked = ["a", "z"].map(|id| RemoteId(id.into())).into();
        let progress = sync.progress().unwrap();
        assert_eq!((progress.assessed, progress.total), (1, 3));
        assert!(!progress.listing_complete);
        sync.seal(Source::Remote, true);
        assert!(sync.progress().unwrap().listing_complete);
        sync.phase = Phase::Normal;
        assert_eq!(sync.progress(), None);
    }

    fn assess(sync: &mut InitialSync, decision: DecisionStatus, evidence: u64, epoch: u64) {
        let mut file = crate::orchestrator::analyzer::tests::fixture();
        file.observations.local_epoch = Some(evidence);
        file.observations.remote_epoch = Some(evidence);
        let outcome = ProcessingOutcome {
            decision,
            results: Vec::new(),
        };
        sync.assessed(&file, &outcome, epoch, &Default::default());
    }

    /// Reconnecting plans one association per item. Counting them when queued reported 100%
    /// minutes before the last one was executed.
    #[test]
    fn a_queued_association_is_not_reported_as_finished() {
        let file = crate::orchestrator::analyzer::tests::fixture();
        let id = file
            .identity
            .remote_id
            .clone()
            .or(file.remote.id.clone())
            .unwrap();
        let mut sync = InitialSync {
            phase: Phase::Remote,
            cohort: [id].into(),
            sealed: true,
            ..InitialSync::default()
        };
        assess(&mut sync, DecisionStatus::Adopt, 1, 1);
        assert_eq!(sync.progress().unwrap().assessed, 0);
        assess(&mut sync, DecisionStatus::NoOp, 1, 1);
        assert_eq!(sync.progress().unwrap().assessed, 1);
    }

    /// Each confirmed operation starts a new epoch, so most redeliveries during a first pass
    /// carry older evidence. They must neither erase reported progress nor complete the pass.
    #[test]
    fn stale_redeliveries_keep_progress_but_not_completion() {
        let file = crate::orchestrator::analyzer::tests::fixture();
        let id = file
            .identity
            .remote_id
            .clone()
            .or(file.remote.id.clone())
            .unwrap();
        let mut sync = InitialSync {
            phase: Phase::Remote,
            cohort: [id].into(),
            sealed: true,
            ..InitialSync::default()
        };
        let assessed = |sync: &InitialSync| sync.progress().unwrap().assessed;

        assess(&mut sync, DecisionStatus::NoOp, 1, 1);
        assert_eq!(assessed(&sync), 1);
        assert!(sync.ready());

        // Another item's operation moved the epoch; the redelivery predates it.
        assess(&mut sync, DecisionStatus::Defer, 1, 2);
        assert_eq!(assessed(&sync), 1);
        assert!(!sync.ready());
        assess(&mut sync, DecisionStatus::NoOp, 1, 2);
        assert_eq!(assessed(&sync), 1);
        assert!(!sync.ready());

        // Current evidence completes it again; newly planned work is reported as remaining.
        assess(&mut sync, DecisionStatus::NoOp, 2, 2);
        assert!(sync.ready());
        assess(&mut sync, DecisionStatus::Ready, 2, 2);
        assert_eq!(assessed(&sync), 0);
        assert!(!sync.ready());
    }

    /// The local and remote rounds of one epoch are delivered independently, so a File that
    /// predates the round that settled its item can arrive last, and no read follows it.
    #[test]
    fn a_superseded_delivery_does_not_unsettle_an_item_of_the_same_epoch() {
        let file = crate::orchestrator::analyzer::tests::fixture();
        let id = file
            .identity
            .remote_id
            .clone()
            .or(file.remote.id.clone())
            .unwrap();
        let mut sync = InitialSync {
            phase: Phase::Remote,
            cohort: [id].into(),
            sealed: true,
            ..InitialSync::default()
        };
        assess(&mut sync, DecisionStatus::NoOp, 3, 3);
        assert!(sync.ready());
        assess(&mut sync, DecisionStatus::Defer, 1, 3);
        assert!(sync.ready());
        assess(&mut sync, DecisionStatus::NoOp, 1, 3);
        assert!(sync.ready());

        // Work planned from any evidence, or a deferral with current evidence, still counts.
        assess(&mut sync, DecisionStatus::Ready, 1, 3);
        assert!(!sync.ready());
        assess(&mut sync, DecisionStatus::NoOp, 3, 3);
        assess(&mut sync, DecisionStatus::Defer, 3, 3);
        assert!(!sync.ready());
    }
}
