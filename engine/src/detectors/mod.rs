//! Internal observation and context services for synchronization.

pub(crate) mod activity;
mod context;
pub(crate) mod observation;

use activity::{ActivityChannel, ActivityGuard, Details, Origin, Phase, Scope, State, Wait};
pub(crate) use context::local_state;
#[cfg(test)]
pub(crate) use context::VERIFY_PARTS;
#[cfg(test)]
pub(crate) use context::{AssociationCandidate, Context as TestContext, Environment, Observations};
use context::{Context, ContextError};
pub(crate) use context::{
    ContextConfig, File, ItemSelector, Members, NameTrade, Owed, PathRoot, Round,
};
#[cfg(test)]
pub(crate) use observation::{
    models::{CaptureEntries, ScopeCapture},
    remote::interfaces::CancellationToken as TestCancellation,
    scanner::Scanner as TestScanner,
    RemoteObservation,
};
pub(crate) use observation::{Observation, ObservationCoverage};
use std::sync::Arc;
/// Consolidation facade consumed by the synchronization lifecycle, without analysis or execution.
pub(crate) struct Detectors {
    context: Context,
    activities: Arc<ActivityChannel>,
}
impl Detectors {
    pub(crate) fn open(config: ContextConfig) -> Result<Self, ContextError> {
        let activities = ActivityChannel::new(Scope {
            account: config.account_id.clone(),
            root: config.sync_root_id.clone(),
        });
        Ok(Self {
            context: Context::open(config)?,
            activities,
        })
    }
    pub(crate) fn current_files(
        &self,
    ) -> Result<(u64, bool, Vec<std::sync::Arc<File>>), ContextError> {
        self.context.current_files()
    }

    /// Whether the Context already holds this complete local read; see
    /// `Context::holds_local_capture`.
    pub(crate) fn holds_local_capture(
        &self,
        epoch: u64,
        observations: &[std::sync::Arc<observation::models::LocalObservation>],
    ) -> bool {
        self.context.holds_local_capture(epoch, observations)
    }

    /// Whether the Context already holds this complete remote read; see
    /// `Context::holds_remote_capture`.
    pub(crate) fn holds_remote_capture(
        &self,
        epoch: u64,
        observations: &[std::sync::Arc<observation::RemoteObservation>],
    ) -> bool {
        self.context.holds_remote_capture(epoch, observations)
    }

    /// Generation and size of the complete remote capture held for `epoch`; see
    /// `Context::remote_capture_generation`.
    pub(crate) fn remote_capture_generation(&self, epoch: u64) -> Option<(u64, usize)> {
        self.context.remote_capture_generation(epoch)
    }

    /// Releases the assembled view once unused for `idle`; see `Context::release_idle_view`.
    pub(crate) fn release_idle_view(&self, idle: std::time::Duration) -> bool {
        self.context.release_idle_view(idle)
    }

    /// Scope-wide Context work so far: (assemblies, Inventory enumerations).
    #[cfg(test)]
    pub(crate) fn scope_work(&self) -> (u64, u64) {
        self.context.scope_work.counts()
    }

    /// See `Context::retain_capture`.
    #[cfg(test)]
    pub(crate) fn retain_capture(&self, item: &crate::models::ItemId, update: impl Fn(&mut File)) {
        self.context.retain_capture(item, update);
    }

    /// See `Context::discard_retained_capture`.
    #[cfg(test)]
    pub(crate) fn discard_retained_capture(&self) {
        self.context.discard_retained_capture();
    }

    /// Whether the Context holds an assembled view.
    #[cfg(test)]
    pub(crate) fn holds_view(&self) -> bool {
        self.context.holds_view()
    }

    /// One item of the current view; see `Context::current_item`.
    pub(crate) fn current_item(
        &self,
        selector: &ItemSelector,
    ) -> Result<Option<File>, ContextError> {
        self.context.current_item(selector)
    }

    /// Items at the given paths of the current view; see `Context::current_paths`.
    pub(crate) fn current_paths(
        &self,
        paths: &std::collections::BTreeSet<crate::models::Path>,
    ) -> Result<(u64, bool, Vec<std::sync::Arc<File>>), ContextError> {
        self.context.current_paths(paths)
    }

    pub(crate) fn horizon(&self) -> Arc<std::sync::atomic::AtomicU64> {
        self.context.horizon.clone()
    }

    pub(crate) fn activity_inbox(&self) -> activity::ActivityInbox {
        self.activities.inbox()
    }

    /// Context consumes the same Observation envelope for complete rounds and individual reads.
    pub(crate) async fn contextualize_batch(
        self: std::sync::Arc<Self>,
        observation: Observation,
        owed: Owed,
        delivery: Option<&ActivityGuard>,
    ) -> Result<Round, ContextError> {
        let state = State::Waiting(Wait::Worker);
        let activity = match delivery {
            Some(delivery) => delivery.child_from(
                Origin::Shared,
                Phase::Contextualize,
                state,
                Details::default(),
            ),
            None => self.activities.shared().begin(
                Origin::Shared,
                None,
                Phase::Contextualize,
                state,
                Details::default(),
            ),
        };
        tokio::task::spawn_blocking(move || {
            activity.set_state(State::Running);
            let result = self
                .context
                .consolidate_observed(observation, &owed, &activity);
            activity.finish(if result.is_ok() {
                State::Complete
            } else {
                State::Failed
            });
            result
        })
        .await
        .map_err(|_| ContextError::InventoryUnavailable)?
    }
    /// Remote evidence counts as current from `remote_epoch` on; see the orchestrator's epochs.
    pub(crate) fn audit_with_preferences(
        &self,
        epoch: u64,
        remote_epoch: u64,
        expected: &crate::models::LocalIdentity,
        preferences: crate::SynchronizationPreferences,
    ) -> Result<crate::SynchronizationAudit, ContextError> {
        let activity = self.activities.shared().begin(
            Origin::Shared,
            None,
            Phase::Audit,
            State::Running,
            Details::default(),
        );
        let result =
            self.context
                .audit_observed(epoch, remote_epoch, expected, &activity, preferences);
        activity.finish(if result.is_ok() {
            State::Complete
        } else {
            State::Failed
        });
        result
    }
    /// Persisted remote IDs and required content for one remote round, from one enumeration.
    pub(crate) fn remote_round_inputs(
        &self,
        activity: ActivityGuard,
    ) -> Result<context::RemoteRoundInputs, ContextError> {
        activity.set_state(State::Running);
        let result = self.context.remote_round_inputs(&activity);
        activity.finish(if result.is_ok() {
            State::Complete
        } else {
            State::Failed
        });
        result
    }
}

pub(crate) mod sources;

/// Policy for the caller's fresh read-only local verification.
pub(crate) enum LocalVerification {
    Once,
    ExpandLimit,
}

/// Returns a complete pinned-root read for an execution precondition.
/// This never submits observations or alters the source capture horizon.
pub(crate) fn verify_local_scope(
    root: crate::models::Path,
    scope: crate::models::SyncRootId,
    provider: &crate::ProviderId,
    hidden: Option<std::sync::Arc<crate::hidden::HiddenFolders>>,
    verification: LocalVerification,
) -> Result<
    std::collections::BTreeMap<crate::models::Path, std::sync::Arc<observation::LocalObservation>>,
    (),
> {
    use observation::{
        remote::interfaces::CancellationToken,
        scanner::{ScanIssueKind, Scanner},
    };
    let mut scanner = Scanner::open(root, scope, provider)
        .map_err(|_| ())?
        .leaving_out(hidden);
    let cancellation = CancellationToken::new();
    loop {
        let scan = scanner.scan(&cancellation).map_err(|_| ())?;
        if scan.coverage == ObservationCoverage::Complete {
            return Ok(scan.entries);
        }
        if !matches!(verification, LocalVerification::ExpandLimit)
            || !scan
                .issues
                .iter()
                .any(|issue| issue.kind == ScanIssueKind::LimitReached)
            || !scanner.expand_limit()
        {
            return Err(());
        }
    }
}

impl Detectors {
    /// For a local folder that the user may have chosen with files in it. Called before the first
    /// observation.
    pub(crate) fn pair_present_files(&self) {
        self.context.pair_present_files();
    }
    pub(crate) fn set_on_demand(&self, enabled: bool) {
        self.context.set_on_demand(enabled);
    }
    pub(crate) fn request_materialization(&self, item: crate::models::ItemId) {
        self.context.request_materialization(item);
    }
    pub(crate) fn withdraw_materialization(&self, item: &crate::models::ItemId) {
        self.context.withdraw_materialization(item);
    }
}
impl Detectors {
    /// The remote observer's stored resume point for this scope.
    pub(crate) fn remote_checkpoint(&self) -> Result<Option<String>, ContextError> {
        self.context.remote_checkpoint()
    }

    /// The last confirmed remote state of every item deleted on both replicas.
    pub(crate) fn recorded_deletions(
        &self,
    ) -> Result<Vec<crate::inventory::models::RemoteState>, ContextError> {
        self.context.recorded_deletions()
    }

    /// Stores the remote observer's resume point for this scope.
    pub(crate) fn store_remote_checkpoint(&self, payload: &str) -> Result<(), ContextError> {
        self.context.store_remote_checkpoint(payload)
    }
}
