//! Account-scoped coordination of pure analysis, ordered execution, and status publication.
//!
//! # Bounded admission and scheduling
//!
//! The bounded producer/consumer pattern is described by Arpaci-Dusseau and
//! Arpaci-Dusseau, *Operating Systems: Three Easy Pieces*, chapters 30 and 31,
//! <https://pages.cs.wisc.edu/~remzi/OSTEP/>. Here Tokio's bounded MPSC channel
//! suspends producers when full; the coordinator also gates intake by queued work
//! independently of occupied execution slots while explicit demands await service.
//! Without demand, occupied slots retain ordinary producer backpressure. Latest observations use a separate
//! channel so invalidation
//! does not depend on draining the work queue. This is backpressure, not a
//! provider request-rate or bandwidth limiter.
//!
//! Explicit user demands receive at most three new-plan admissions before eligible
//! regular work. Continuing reservations finish first. The coordinator otherwise
//! admits the oldest compatible queued plan, allowing unrelated
//! work to bypass a blocked plan but not an earlier conflicting waiter. It retains
//! reservations across plan steps and uses a JoinSet for completion-driven dispatch.
//! The Engine-wide `PerformanceSettings::max_concurrent_operations` bounds active
//! effect tasks in each session; it is not a global cross-account cap or a fixed
//! OS-thread pool. A lower limit only delays admissions: running effects finish. The resource
//! compatibility checks and queue scan make this a dependency-aware admission
//! policy rather than round-robin or strict FIFO. The ordering rule mitigates
//! conflicting-work overtaking but does not establish bounded waiting or universal
//! starvation freedom. See the same textbook's scheduling and concurrency chapters
//! for the distinction between admission policy, fairness and execution mechanism.
//!
//! Harness concurrency scenarios hold provider effects to verify admission and
//! the N+1 bound for N=1, 2 and 4; they do not prove fairness under arbitrary load.
mod analyzer;
mod audit;
pub(crate) mod consolidation;
mod demand;
mod dismissed;
pub(crate) use demand::Demand;
mod epochs;
mod initial_sync;
mod item_map;
mod ledger;
pub(crate) use item_map::ItemMap;
pub(crate) mod observations;
use consolidation::{Consolidator, Coordinator, OperationCounts, Phase, Plan, Snapshots};

mod models;
mod operations;
mod preferences;
pub(crate) use operations::{
    activity as operation_activity, models::OperationResultStatus as DispatchStatus,
    native_reference_destination,
};
pub(crate) mod neighbors;
pub(crate) mod pending;
mod refresh;
mod scheduler;
pub(crate) mod stall;
pub(crate) use crate::detectors::activity::Source;
use crate::inventory::models::RecoveryIssue;
use crate::{
    accounts::Accounts,
    activity::{ActivityContext, CorrelationReference, Scope},
    detectors::{activity::ActivityInbox, File, ObservationCoverage},
    inventory::{
        models::WriteStatus, ActivityInbox as InventoryInbox, ActivityOrigin, Inventory,
        InventoryConfig,
    },
    models::{DateTime, Evidence, Id},
    synchronization::*,
};
use analyzer::{
    activity::{ActivityInbox as AnalyzerInbox, Snapshot as AnalyzerSnapshot},
    DecisionStatus, ExecutionStatus,
};
pub(crate) use models::OrchestratorConfig;
use models::ProcessingOutcome;
use operations::{
    models::{
        ExecuteOperationRequest, OperationAction, OperationResultStatus, OperatorConfig,
        OperatorErrorKind,
    },
    ActivityInbox as OperationsInbox, ActivityScope as OperationsScope, Operator, OperatorFactory,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::PathBuf,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::{mpsc, watch, RwLock};
const QUEUE_CAPACITY: usize = 32;

/// Shared inputs a session reads while it runs.
pub(crate) struct SessionChannels {
    pub(crate) detectors: ActivityInbox,
    pub(crate) inventory: InventoryInbox,
    /// Engine-wide performance parameters.
    pub(crate) performance: watch::Receiver<PerformanceSettings>,
    /// Engine-wide automatic pause.
    pub(crate) pause: watch::Receiver<Option<AutomaticPause>>,
}

/// Durable attention is restored before publishing a session's first snapshot;
/// no provider round or new synchronization decision is required to know it exists.
#[derive(Default)]
struct Restored {
    initial_sync: initial_sync::InitialSync,
    conflicts: Vec<SynchronizationPending>,
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HarnessActivity {
    pub session: u64,
    pub publication: u64,
    pub analyzer: u64,
    pub operations: u64,
    pub detectors: u64,
    pub inventory: u64,
    pub busy: bool,
}

/// Producer handle to a bounded per-account File queue. It exposes no Analyzer or Operator.
pub(crate) struct OrchestratorHandle {
    /// Engine-wide parameters, also read by this session's detectors.
    pub(crate) performance: watch::Receiver<PerformanceSettings>,
    pub(crate) pause: watch::Receiver<Option<AutomaticPause>>,
    pub(crate) consent: Arc<preferences::Consent>,
    ledger: ledger::Shared,
    on_demand: Arc<std::sync::atomic::AtomicBool>,
    demands: Arc<demand::Demands>,
    pub(crate) admission: Arc<tokio::sync::Mutex<()>>,
    pub(crate) effects: Arc<RwLock<()>>,
    config: OrchestratorConfig,
    files: mpsc::Sender<Command>,
    stop: watch::Sender<bool>,
    finished: watch::Receiver<bool>,
    status: watch::Receiver<SynchronizationStatus>,
    snapshots: Snapshots,
    pub(crate) coordinator: Arc<Coordinator>,
    pub(crate) observations: Arc<observations::Observations>,
    #[cfg(test)]
    analyzer_activities: AnalyzerInbox,
    detector_activities: ActivityInbox,
    #[cfg(test)]
    operation_activities: OperationsInbox,
    inventory_activities: InventoryInbox,
    capture_epoch: Arc<std::sync::atomic::AtomicU64>,
    /// Newest epoch whose effect may have changed the remote replica.
    remote_epoch: Arc<std::sync::atomic::AtomicU64>,
    local_refresh: Arc<tokio::sync::Notify>,
    remote_refresh: Arc<tokio::sync::Notify>,
    /// Sources asked for a complete new reading, local then remote.
    reread: [Arc<std::sync::atomic::AtomicBool>; 2],
    #[cfg(test)]
    stall_limit: Arc<std::sync::atomic::AtomicU64>,
    #[cfg(test)]
    outdating: Arc<std::sync::atomic::AtomicBool>,
}
impl Drop for OrchestratorHandle {
    fn drop(&mut self) {
        self.detector_activities.close();
        self.inventory_activities.close();
        self.stop.send_replace(true);
    }
}
impl OrchestratorHandle {
    /// What the next round has to deliver besides the Files that changed.
    pub(crate) fn owed(&self) -> crate::detectors::Owed {
        self.ledger.owed(&self.consent)
    }

    pub(crate) fn demand(&self, item: crate::models::ItemId) -> demand::Demand {
        self.demands.register(item)
    }

    pub(crate) fn cancel_demand(&self, item: &crate::models::ItemId) {
        self.demands.cancel(item);
    }

    pub(crate) fn requested(&self, item: Option<&crate::models::ItemId>) -> bool {
        self.demands.contains(item)
    }

    pub(crate) fn set_on_demand(&self, enabled: bool) {
        self.on_demand
            .store(enabled, std::sync::atomic::Ordering::Release);
        self.request_refresh();
    }

    pub(crate) async fn attach_auditor(&self, detectors: Arc<crate::detectors::Detectors>) {
        let _ = self.files.send(Command::AttachAuditor(detectors)).await;
    }

    pub(crate) async fn audit(
        &self,
        requested: std::time::Instant,
    ) -> crate::EngineResult<SynchronizationAudit> {
        let (reply, receive) = tokio::sync::oneshot::channel();
        self.files
            .send(Command::Audit(requested, reply))
            .await
            .map_err(|_| audit::stopped())?;
        receive.await.map_err(|_| audit::stopped())?
    }

    pub(crate) fn stopping(&self) -> bool {
        *self.stop.borrow() || self.is_finished()
    }

    /// A reviewed choice invalidates older rounds and wakes both evidence producers.
    pub(crate) fn request_refresh(&self) {
        epochs::advance(&self.capture_epoch, &self.remote_epoch, true);
        self.local_refresh.notify_one();
        self.remote_refresh.notify_one();
    }
    /// Sample before source I/O; effects invalidate captures that started in an older epoch.
    pub(crate) fn collection_epoch(&self) -> u64 {
        self.capture_epoch.load(std::sync::atomic::Ordering::SeqCst)
    }
    /// Newest epoch whose effect may have changed the remote replica: remote evidence
    /// collected before it is no longer current.
    pub(crate) fn remote_collection_epoch(&self) -> u64 {
        self.remote_epoch.load(std::sync::atomic::Ordering::SeqCst)
    }
    /// The File's remote collection epoch, settled through the present epoch while no
    /// effect changed the remote replica. The File itself is left as it is.
    pub(crate) fn settled_remote_epoch(&self, file: &File) -> Option<u64> {
        file.observations.remote_epoch.map(|collected| {
            epochs::remote_current_through(&self.capture_epoch, &self.remote_epoch, collected)
        })
    }
    /// Takes a pending request to discard what `source` had read and read everything again.
    pub(crate) fn take_reread(&self, source: Source) -> bool {
        self.reread[source as usize].swap(false, std::sync::atomic::Ordering::SeqCst)
    }
    /// Verifies the account again from complete new readings.
    pub(crate) async fn retry_verification(&self) -> Result<(), SynchronizationErrorKind> {
        self.files
            .send(Command::RetryVerification)
            .await
            .map_err(|_| SynchronizationErrorKind::Stopped)
    }
    /// Forgets what was recorded about `item` and compares its copies as if they were new.
    pub(crate) async fn compare_again(
        &self,
        item: SynchronizationItem,
    ) -> Result<(), SynchronizationErrorKind> {
        let (reply, result) = tokio::sync::oneshot::channel();
        self.files
            .send(Command::CompareAgain(item, reply))
            .await
            .map_err(|_| SynchronizationErrorKind::Stopped)?;
        result
            .await
            .map_err(|_| SynchronizationErrorKind::Stopped)?
    }
    /// Puts the notice of `item` aside; `false` when there is none that can be.
    pub(crate) async fn dismiss(
        &self,
        item: SynchronizationItem,
    ) -> Result<bool, SynchronizationErrorKind> {
        let (reply, result) = tokio::sync::oneshot::channel();
        self.files
            .send(Command::Dismiss(item, reply))
            .await
            .map_err(|_| SynchronizationErrorKind::Stopped)?;
        result.await.map_err(|_| SynchronizationErrorKind::Stopped)
    }
    /// Outdates every reading without asking for the ones that would replace it.
    #[cfg(test)]
    pub(crate) fn outdate_readings(&self) {
        epochs::advance(&self.capture_epoch, &self.remote_epoch, true);
    }
    /// Outdates every reading as soon as it is recorded, while `on`.
    #[cfg(test)]
    pub(crate) fn outdate_every_reading(&self, on: bool) {
        self.outdating
            .store(on, std::sync::atomic::Ordering::SeqCst);
        self.outdate_readings();
    }
    #[cfg(test)]
    pub(crate) fn set_stall_limit(&self, limit: std::time::Duration) {
        self.stall_limit.store(
            limit.as_millis() as u64,
            std::sync::atomic::Ordering::SeqCst,
        );
    }
    /// Await a coalesced request to collect current local evidence.
    pub(crate) async fn local_refresh(&self) {
        self.local_refresh.notified().await;
    }
    /// Await a coalesced request to collect current remote evidence.
    pub(crate) async fn remote_refresh(&self) {
        self.remote_refresh.notified().await;
    }
    pub(crate) async fn complete_round(
        &self,
        round: pending::CompletedRound,
    ) -> Result<(), SynchronizationErrorKind> {
        self.files
            .send(Command::RoundCompleted(round))
            .await
            .map_err(|_| SynchronizationErrorKind::Stopped)
    }
    pub(crate) fn answer_deletions(&self, ids: &[String], allow: bool) -> bool {
        if self.is_finished() || !self.consent.answer(ids, allow) {
            return false;
        }
        // An answer changes what the analysis may decide, not what the sources hold: a
        // new epoch makes both deliver their next read, so the items are analyzed again.
        self.request_refresh();
        true
    }
    /// Waits for the references whose deletion the user refused: without their remote item they
    /// open nothing, and only this session knows that they must come back.
    pub(crate) async fn refused_references(&self) {
        const PATIENCE: std::time::Duration = std::time::Duration::from_secs(20);
        let mut finished = self.finished.clone();
        tokio::select! {
            _ = self.consent.references_returned(PATIENCE) => {}
            _ = finished.wait_for(|finished| *finished) => {}
        }
    }
    /// What currently holds `item` back, if anything.
    pub(crate) fn item_pending(
        &self,
        item: &crate::models::ItemId,
    ) -> Option<SynchronizationPending> {
        let item = SynchronizationItem {
            item_id: Some(item.clone()),
            remote_id: None,
            local_path: None,
            display_name: None,
        };
        self.coordinator.pending().matching(&item).next().cloned()
    }
    pub(crate) fn config(&self) -> &OrchestratorConfig {
        &self.config
    }
    pub(crate) fn is_finished(&self) -> bool {
        *self.finished.borrow()
    }
    pub(crate) fn status(&self) -> SynchronizationStatus {
        self.status.borrow().clone()
    }
    #[cfg(test)]
    pub(crate) fn subscribe_snapshots(&self) -> Snapshots {
        self.snapshots.clone()
    }

    pub(crate) fn snapshot(&self) -> Arc<consolidation::RootSnapshot> {
        self.snapshots.latest()
    }

    /// Direct activity revisions for temporally fenced Harness observations.
    #[cfg(test)]
    pub(crate) fn harness_activity(&self) -> HarnessActivity {
        let root = self.snapshot();
        let analyzer = self.analyzer_activities.snapshot();
        let operations = self.operation_activities.snapshot();
        let detectors = self.detector_activities.snapshot();
        let inventory = self.inventory_activities.snapshot();
        HarnessActivity {
            session: root.session,
            publication: root.revision,
            analyzer: analyzer.revision,
            operations: operations.as_ref().map_or(0, |s| s.revision),
            detectors: detectors.revision,
            inventory: inventory.revision,
            busy: root.work.active_plans > 0
                || root.work.queued_plans > 0
                || root.queued_commands.is_some_and(|n| n > 0)
                || root.audit_running
                || analyzer.state == crate::orchestrator::analyzer::activity::State::Running
                || operations.is_some_and(|s| !s.current.is_empty())
                || detectors
                    .scans
                    .iter()
                    .flatten()
                    .any(|s| s.state == crate::SynchronizationScanState::Reading)
                || !inventory.current.is_empty(),
        }
    }

    #[cfg(test)]
    fn operation_activity(&self) -> Vec<operations::Activity> {
        self.operation_activities.current()
    }

    #[cfg(test)]
    fn analyzer_activity(&self) -> AnalyzerSnapshot {
        self.analyzer_activities.snapshot()
    }

    pub(crate) fn subscribe(&self) -> SynchronizationSubscription {
        SynchronizationSubscription {
            receiver: self.status.clone(),
        }
    }
    /// Backpressure keeps observations bounded; a stopped worker rejects new work.
    pub(crate) async fn submit(&self, file: File) -> Result<(), SynchronizationErrorKind> {
        self.submit_correlated(Arc::new(file), None).await
    }

    /// Hands a File to the worker. It stays shared with the sender's assembled view and is
    /// copied only if the worker has to change it, so an idle round copies no File.
    pub(crate) async fn submit_correlated(
        &self,
        file: Arc<File>,
        correlation: Option<CorrelationReference>,
    ) -> Result<(), SynchronizationErrorKind> {
        if *self.stop.borrow() || self.is_finished() {
            return Err(SynchronizationErrorKind::Stopped);
        }
        self.files
            .send(Command::File(file, correlation))
            .await
            .map_err(|_| SynchronizationErrorKind::Stopped)
    }
    pub(crate) async fn source_status(
        &self,
        source: Source,
        scanning: bool,
        issue: Option<SynchronizationIssue>,
    ) -> Result<(), SynchronizationErrorKind> {
        self.files
            .send(Command::Source(source, scanning, issue))
            .await
            .map_err(|_| SynchronizationErrorKind::Stopped)
    }
    pub(crate) async fn source_capture(
        &self,
        source: Source,
        complete_epoch: Option<u64>,
    ) -> Result<(), SynchronizationErrorKind> {
        self.files
            .send(Command::Capture(source, complete_epoch))
            .await
            .map_err(|_| SynchronizationErrorKind::Stopped)
    }
    /// Stops accepting work, drains only the currently executing step, and waits for termination.
    pub(crate) async fn stop(&self) -> SynchronizationStatus {
        self.detector_activities.close();
        self.stop.send_replace(true);
        let mut finished = self.finished.clone();
        while !*finished.borrow_and_update() {
            if finished.changed().await.is_err() {
                break;
            }
        }
        self.status()
    }
}
/// Opens the existing Inventory and operator services without collecting or interpreting evidence.
pub(crate) fn open(
    config: OrchestratorConfig,
    directory: PathBuf,
    accounts: Accounts,
    providers: crate::providers::Providers,
    ownership: Arc<RwLock<()>>,
    writer: Arc<dyn Send + Sync>,
    channels: SessionChannels,
) -> Result<OrchestratorHandle, SynchronizationErrorKind> {
    let SessionChannels {
        detectors: detector_activities,
        inventory: inventory_activities,
        performance,
        pause,
    } = channels;
    let scope = detector_activities.scope();
    if scope.account != config.roots.account_id || scope.root != config.sync_root_id {
        return Err(SynchronizationErrorKind::InvalidConfiguration);
    }
    if inventory_activities.scope().account != config.roots.account_id
        || inventory_activities.scope().root.as_ref() != Some(&config.sync_root_id)
    {
        return Err(SynchronizationErrorKind::InvalidConfiguration);
    }
    let inventory = Arc::new(
        Inventory::open_observed(
            InventoryConfig {
                directory,
                account_id: config.roots.account_id.clone(),
            },
            inventory_activities.clone(),
            ActivityOrigin::Operations,
        )
        .map_err(|_| SynchronizationErrorKind::InventoryUnavailable)?,
    );
    let restored = Restored {
        initial_sync: initial_sync::InitialSync::open(inventory.clone(), &config)?,
        conflicts: inventory
            .enumerate(crate::inventory::models::InventoryScopeQuery {
                account_id: config.roots.account_id.clone(),
                sync_root_id: config.sync_root_id.clone(),
            })
            .map_err(|_| SynchronizationErrorKind::InventoryUnavailable)?
            .into_iter()
            .filter(|snapshot| {
                let hidden = config.hidden.as_ref();
                !hidden.is_some_and(|hidden| hidden.leaves_out_record(snapshot))
            })
            .filter_map(|snapshot| {
                let conflict = snapshot
                    .prior_conflict
                    .filter(|conflict| !conflict.resolved)?;
                Some(SynchronizationPending {
                    item: SynchronizationItem {
                        item_id: snapshot.identity.item_id,
                        remote_id: snapshot.identity.remote_id,
                        local_path: snapshot.local_path,
                        display_name: match conflict.local.name {
                            Evidence::Known(name) => Some(name),
                            _ => None,
                        },
                    },
                    issue: issue(SynchronizationIssueKind::Conflict, false),
                    since: DateTime {
                        unix_millis: conflict.updated_at.unix_millis,
                    },
                    missing: Vec::new(),
                    interruption: None,
                })
            })
            .collect(),
    };
    let operator = operations::DefaultOperatorFactory::new(accounts, inventory, providers)
        .create(OperatorConfig {
            verified_portal_root: config.verified_portal_root,
            preferences: config.preferences,
            expected_root_identity: config.expected_root_identity.clone(),
            trash_propagation_authorized: config.trash_propagation_authorized,
            initial_association_authorized: config.initial_association_authorized,
            former: config.former.clone(),
            hidden: config.hidden.clone(),
            account_id: config.roots.account_id.clone(),
            sync_root_id: config.sync_root_id.clone(),
            provider_id: config.provider_id.clone(),
            local_root: config.roots.local_root.clone(),
            remote_root_id: config.roots.remote_root_id.clone(),
        })
        .map_err(|error| match error.code {
            OperatorErrorKind::UnsupportedProvider => SynchronizationErrorKind::UnsupportedProvider,
            OperatorErrorKind::PermissionDenied => SynchronizationErrorKind::AccountUnavailable,
            _ => SynchronizationErrorKind::LocalRootUnavailable,
        })?;
    Ok(start_guarded(
        config,
        operator,
        ownership,
        QUEUE_CAPACITY,
        Some(writer),
        restored,
        SessionChannels {
            detectors: detector_activities,
            inventory: inventory_activities,
            performance,
            pause,
        },
    ))
}
/// Sequential test session.
#[cfg(test)]
fn start(
    config: OrchestratorConfig,
    operator: Box<dyn Operator>,
    ownership: Arc<RwLock<()>>,
    capacity: usize,
) -> OrchestratorHandle {
    start_concurrent(
        config,
        operator,
        ownership,
        capacity,
        std::num::NonZeroUsize::MIN,
    )
}
#[cfg(test)]
fn start_concurrent(
    config: OrchestratorConfig,
    operator: Box<dyn Operator>,
    ownership: Arc<RwLock<()>>,
    capacity: usize,
    limit: std::num::NonZeroUsize,
) -> OrchestratorHandle {
    let inbox = ActivityInbox::test_scope(crate::detectors::activity::Scope {
        account: config.roots.account_id.clone(),
        root: config.sync_root_id.clone(),
    });
    let inventory = InventoryInbox::new(crate::inventory::ActivityScope {
        account: config.roots.account_id.clone(),
        root: Some(config.sync_root_id.clone()),
    });
    start_guarded(
        config,
        operator,
        ownership,
        capacity,
        None,
        Restored::default(),
        SessionChannels {
            detectors: inbox,
            inventory,
            performance: watch::channel(PerformanceSettings {
                max_concurrent_operations: limit,
                ..Default::default()
            })
            .1,
            pause: watch::channel(None).1,
        },
    )
}
fn start_guarded(
    config: OrchestratorConfig,
    operator: Box<dyn Operator>,
    ownership: Arc<RwLock<()>>,
    capacity: usize,
    writer: Option<Arc<dyn Send + Sync>>,
    restored: Restored,
    channels: SessionChannels,
) -> OrchestratorHandle {
    let SessionChannels {
        detectors: detector_activities,
        inventory: inventory_activities,
        performance,
        pause,
    } = channels;
    let mut initial = SynchronizationStatus::new(
        config.roots.account_id.clone(),
        SynchronizationState::Waiting,
    );
    initial.activity = SynchronizationActivity::Observing;
    let (status, status_rx) = watch::channel(initial);
    let (stop, stop_rx) = watch::channel(false);
    let (finished, finished_rx) = watch::channel(false);
    let (files, files_rx) = mpsc::channel(capacity);
    let coordinator = Coordinator::new(&config);
    let observations = Arc::new(observations::Observations::default());
    let capture_epoch = coordinator.epoch.clone();
    let remote_epoch = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let local_refresh = Arc::new(tokio::sync::Notify::new());
    let remote_refresh = Arc::new(tokio::sync::Notify::new());
    let reread: [Arc<std::sync::atomic::AtomicBool>; 2] = Default::default();
    #[cfg(test)]
    let outdating = Arc::<std::sync::atomic::AtomicBool>::default();
    let stall_limit = Arc::new(std::sync::atomic::AtomicU64::new(
        stall::LIMIT.as_millis() as u64
    ));
    let operation_activities = OperationsInbox::new(OperationsScope {
        account: config.roots.account_id.clone(),
        root: config.sync_root_id.clone(),
    });
    let analyzer_activities = AnalyzerInbox::new(Scope {
        account: config.roots.account_id.clone(),
        root: config.sync_root_id.clone(),
    });
    let admission = Arc::new(tokio::sync::Mutex::new(()));
    let effects = Arc::new(RwLock::new(()));
    let on_demand = Arc::new(std::sync::atomic::AtomicBool::new(config.roots.on_demand));
    let consent = Arc::new(preferences::Consent::default());
    let demands = Arc::new(demand::Demands::default());
    let ledger = ledger::Shared::default();
    let mut worker = Orchestrator {
        consent: consent.clone(),
        ledger: ledger.clone(),
        on_demand: on_demand.clone(),
        demands: demands.clone(),
        initial_sync: restored.initial_sync,
        observations: observations.clone(),
        admission: admission.clone(),
        audits: Default::default(),
        coordinator: coordinator.clone(),
        operation_counts: OperationCounts::default(),
        analyzer_activities: analyzer_activities.clone(),
        operation_activities: operation_activities.clone(),
        _writer: writer,
        capture_epoch: capture_epoch.clone(),
        remote_epoch: remote_epoch.clone(),
        local_refresh: local_refresh.clone(),
        remote_refresh: remote_refresh.clone(),
        reread: reread.clone(),
        stall_limit: stall_limit.clone(),
        #[cfg(test)]
        outdating: outdating.clone(),
        stall: Default::default(),
        dismissed: Default::default(),
        config: config.clone(),
        operator: Arc::from(operator),
        queued: Default::default(),
        active_items: Default::default(),
        effects: effects.clone(),
        status: status.clone(),
        stop: stop_rx,
        blockers: Default::default(),
        forgotten: Default::default(),
        sources: BTreeMap::new(),
        scanning_sources: BTreeSet::new(),
        complete_captures: BTreeMap::new(),
        recovery_failed: false,
        refresh_after: None,
        refresh_wait: None,
        affected: Default::default(),
        received: (None, None),
        unchanged: BTreeMap::new(),
        reconciliation: Default::default(),
        retries: Default::default(),
        performance: performance.clone(),
        performance_live: true,
        pause: pause.clone(),
        pause_live: true,
    };
    for pending in restored.conflicts {
        let key = key(&pending.item);
        worker.block(pending.item.clone(), pending.issue.clone());
        worker.pending().insert(key, pending);
    }
    worker.coordinator.update(&worker, None);
    let (consolidator, snapshots) = Consolidator::new(
        coordinator.clone(),
        detector_activities.clone(),
        operation_activities.clone(),
        inventory_activities.clone(),
        analyzer_activities.clone(),
    );
    let task = tokio::spawn(async move {
        worker.run(files_rx, ownership).await;
    });
    tokio::spawn(consolidator.supervise(
        task,
        files.downgrade(),
        stop.subscribe(),
        status,
        finished,
    ));
    OrchestratorHandle {
        consent,
        ledger,
        effects,
        on_demand,
        demands,
        admission,
        config,
        files,
        stop,
        finished: finished_rx,
        status: status_rx,
        snapshots,
        coordinator,
        observations,
        #[cfg(test)]
        analyzer_activities,
        detector_activities,
        #[cfg(test)]
        operation_activities,
        inventory_activities,
        capture_epoch,
        remote_epoch,
        local_refresh,
        remote_refresh,
        reread,
        #[cfg(test)]
        stall_limit,
        #[cfg(test)]
        outdating,
        performance,
        pause,
    }
}
enum Command {
    AttachAuditor(Arc<crate::detectors::Detectors>),
    Audit(
        std::time::Instant,
        tokio::sync::oneshot::Sender<crate::EngineResult<SynchronizationAudit>>,
    ),
    File(Arc<File>, Option<CorrelationReference>),
    Source(Source, bool, Option<SynchronizationIssue>),
    Capture(Source, Option<u64>),
    RoundCompleted(pending::CompletedRound),
    RetryVerification,
    CompareAgain(
        SynchronizationItem,
        tokio::sync::oneshot::Sender<Result<(), SynchronizationErrorKind>>,
    ),
    Dismiss(SynchronizationItem, tokio::sync::oneshot::Sender<bool>),
}
struct Orchestrator {
    consent: Arc<preferences::Consent>,
    ledger: ledger::Shared,
    on_demand: Arc<std::sync::atomic::AtomicBool>,
    demands: Arc<demand::Demands>,
    observations: Arc<observations::Observations>,
    initial_sync: initial_sync::InitialSync,
    admission: Arc<tokio::sync::Mutex<()>>,
    audits: audit::Audits,
    coordinator: Arc<Coordinator>,
    operation_counts: OperationCounts,
    analyzer_activities: AnalyzerInbox,
    operation_activities: OperationsInbox,
    _writer: Option<Arc<dyn Send + Sync>>,
    capture_epoch: Arc<std::sync::atomic::AtomicU64>,
    remote_epoch: Arc<std::sync::atomic::AtomicU64>,
    local_refresh: Arc<tokio::sync::Notify>,
    remote_refresh: Arc<tokio::sync::Notify>,
    reread: [Arc<std::sync::atomic::AtomicBool>; 2],
    /// Milliseconds; tests shorten it.
    stall_limit: Arc<std::sync::atomic::AtomicU64>,
    #[cfg(test)]
    outdating: Arc<std::sync::atomic::AtomicBool>,
    stall: stall::Watch,
    dismissed: dismissed::Dismissed,
    config: OrchestratorConfig,
    operator: Arc<dyn Operator>,
    queued: std::collections::VecDeque<scheduler::ExecutionPlan>,
    active_items: BTreeSet<SynchronizationItem>,
    effects: Arc<RwLock<()>>,
    status: watch::Sender<SynchronizationStatus>,
    stop: watch::Receiver<bool>,
    blockers: item_map::ItemMap<(SynchronizationItem, SynchronizationIssue)>,
    /// Items whose record was discarded in this session. What a view made before that still
    /// tells about them is no longer true.
    forgotten: BTreeSet<crate::models::ItemId>,
    sources: BTreeMap<Source, Option<SynchronizationIssue>>,
    scanning_sources: BTreeSet<Source>,
    complete_captures: BTreeMap<Source, u64>,
    /// Newest local and remote captures behind the Files received so far.
    received: (Option<u64>, Option<u64>),
    recovery_failed: bool,
    refresh_after: Option<u64>,
    refresh_wait: Option<crate::performance::Sample>,
    affected: refresh::Refresh,
    /// Items whose last complete analysis needed no action, by fingerprint of its inputs.
    /// Entries are dropped when an item leaves both replicas' latest complete rounds.
    unchanged: BTreeMap<crate::models::ItemId, u128>,
    reconciliation: pending::Reconciliation,
    retries: pending::Retries,
    performance: watch::Receiver<PerformanceSettings>,
    /// False once the Engine dropped its settings sender; the last value stays in force.
    performance_live: bool,
    pause: watch::Receiver<Option<AutomaticPause>>,
    pause_live: bool,
}
impl Orchestrator {
    /// Whether a queued plan may start now. A paused session still finishes plans
    /// that already hold reservations and, when allowed, serves explicit demands.
    fn admissible(&self, continuing: bool, demanded: bool) -> bool {
        match *self.pause.borrow() {
            None => true,
            Some(pause) => continuing || (demanded && pause.allow_explicit_downloads),
        }
    }
    fn concurrency(&self) -> usize {
        self.performance.borrow().max_concurrent_operations.get()
    }
    async fn run(&mut self, mut files: mpsc::Receiver<Command>, ownership: Arc<RwLock<()>>) {
        {
            let gate = self.admission.clone();
            let _admission = gate.lock().await;
            let preparation = self.coordinator.begin(Phase::Preparing, None);
            let _lease = ownership.clone().read_owned().await;
            drop(preparation);
            self.recover_pending().await;
        }
        self.coordinator.mark_ready();
        let mut tasks = tokio::task::JoinSet::new();
        let mut fairness = demand::Fairness::default();
        let mut reservations: BTreeMap<SynchronizationItem, scheduler::Resources> = BTreeMap::new();
        loop {
            // Oldest compatible work may pass unrelated blocked work, but never an
            // earlier conflicting waiter. Reservations survive all steps of a plan.
            while tasks.len() < self.concurrency() {
                let eligible = self
                    .queued
                    .iter()
                    .enumerate()
                    .filter(|(index, plan)| {
                        reservations.contains_key(&plan.item)
                            || (reservations
                                .values()
                                .all(|held| !held.conflicts(&plan.resources))
                                && self
                                    .queued
                                    .iter()
                                    .take(*index)
                                    .all(|waiting| !waiting.resources.conflicts(&plan.resources)))
                    })
                    .map(|(index, plan)| {
                        (
                            index,
                            reservations.contains_key(&plan.item),
                            self.demands.contains(plan.item.item_id.as_ref()),
                        )
                    })
                    .filter(|(_, continuing, demanded)| self.admissible(*continuing, *demanded));
                let next = fairness.select(eligible);
                let Some(index) = next else {
                    break;
                };
                let plan = self.queued.remove(index).unwrap();
                let item = plan.item.clone();
                reservations
                    .entry(item.clone())
                    .or_insert_with(|| plan.resources.clone());
                match self.next_step(plan).await {
                    Ok(flight) => {
                        let operator = self.operator.clone();
                        let activities = self.operation_activities.clone();
                        let owner = ownership.clone().read_owned().await;
                        let effects = self.effects.clone().read_owned().await;
                        let writer = self._writer.clone();
                        tasks.spawn(async move {
                            let (_owner, _effects) = (owner, effects);
                            let _writer = writer;
                            let result = activities
                                .observe_with_context(
                                    flight.context.clone(),
                                    operator.execute_controlled(
                                        flight.request.clone(),
                                        flight.guard.clone(),
                                    ),
                                )
                                .await;
                            (flight, result)
                        });
                    }
                    Err(plan) => {
                        reservations.remove(&item);
                        self.finish_plan(*plan);
                    }
                }
            }
            let automatic = self.active_items.is_empty()
                && (self.audit_eligible() || !self.audits.requests.is_empty());
            // A paused session resumes its retries with the rest of its routine work.
            let retry = self
                .retries
                .deadline()
                .filter(|_| self.pause.borrow().is_none());
            let stall = self.stall_deadline();
            let file = tokio::select! {biased;
                _=self.stop.changed()=>break,
                result=tasks.join_next(), if !tasks.is_empty() => {
                    let (flight, result) = result.expect("active execution").expect("operation task failed");
                    let plan = self.complete_step(flight, result);
                    self.queued.push_front(plan);
                    self.coordinator.update(self, None);
                    continue;
                },
                _=async { tokio::time::sleep_until(retry.unwrap().into()).await }, if retry.is_some() => {
                    // Unchanged reads are not delivered again: a new epoch makes both sources
                    // deliver their next one, so the items that failed are analyzed again.
                    self.retries.announce(std::time::Instant::now());
                    epochs::advance(&self.capture_epoch, &self.remote_epoch, true);
                    self.local_refresh.notify_one();
                    self.remote_refresh.notify_one();
                    continue;
                },
                file=files.recv(), if self.queued.len() < QUEUE_CAPACITY && (tasks.len() < self.concurrency() || self.demands.pending()) => match file {Some(file)=>file,None=>break},
                _=self.demands.changed() => continue,
                changed=self.performance.changed(), if self.performance_live => {
                    self.performance_live = changed.is_ok();
                    continue;
                },
                changed=self.pause.changed(), if self.pause_live => {
                    self.pause_live = changed.is_ok();
                    self.coordinator.update(self, None);
                    continue;
                },
                _=async { tokio::time::sleep_until(stall.unwrap().into()).await }, if stall.is_some() && !automatic => {
                    self.sample_stall();
                    continue;
                },
                _=std::future::ready(()), if automatic => {
                    // The worker owns normal execution admission. Queued work wins above;
                    // assisted choices already waiting on the gate win its FIFO admission.
                    let gate = self.admission.clone();
                    let _admission = tokio::select! {biased;
                        _=self.stop.changed()=>break,
                        guard=gate.lock()=>guard,
                    };
                    if !files.is_empty() || (!self.audit_eligible() && self.audits.requests.is_empty()) { continue; }
                    let _owner = tokio::select! {biased;
                        _=self.stop.changed()=>break,
                        guard=ownership.clone().read_owned()=>guard,
                    };
                    if !files.is_empty() { continue; }
                    let requests = std::mem::take(&mut self.audits.requests);
                    let requested = requests.iter().map(|(time, _)| *time).max()
                        .unwrap_or_else(std::time::Instant::now);
                    let result = self.run_audit(requested).await;
                    if !self.coordinator.publish_boundary().await { break; }
                    for (_, reply) in requests { let _ = reply.send(result.clone()); }
                    continue;
                },
            };
            if *self.stop.borrow() {
                break;
            }
            let gate = self.admission.clone();
            let _admission = tokio::select! {biased;
                _=self.stop.changed()=>break,
                guard=gate.lock()=>guard,
            };
            // A complete plan holds the connection owner's lease against credential removal.
            let correlation = match &file {
                Command::File(_, correlation) => correlation.clone(),
                _ => None,
            };
            // Only an actual wait for the owner is coordination worth journaling.
            let _lease = match ownership.clone().try_read_owned() {
                Ok(lease) => lease,
                Err(_) => {
                    let waiting = self.coordinator.begin(Phase::Ownership, correlation);
                    let lease = tokio::select! {biased;
                        _=self.stop.changed()=>break,
                        lease=ownership.clone().read_owned()=>lease,
                    };
                    drop(waiting);
                    lease
                }
            };
            if *self.stop.borrow() {
                break;
            }
            let frame = self.coordinator.frame();
            let mut quiet = false;
            match file {
                Command::AttachAuditor(detectors) => self.audits.detectors = Some(detectors),
                Command::Audit(requested, reply) => {
                    self.audits.requests.push((requested, reply));
                }
                Command::File(file, _) if self.superseded(&file) => {
                    crate::performance::event("superseded_file", ());
                    quiet = true;
                }
                Command::File(mut file, correlation) => {
                    if let Some(collected) = file.observations.remote_epoch {
                        let current = epochs::remote_current_through(
                            &self.capture_epoch,
                            &self.remote_epoch,
                            collected,
                        );
                        if current != collected {
                            Arc::make_mut(&mut file).observations.remote_epoch = Some(current);
                        }
                    }
                    let input = file.clone();
                    let result = self.process_correlated(file, correlation).await;
                    quiet = result.decision == DecisionStatus::NoOp && result.results.is_empty();
                    self.ledger.assessed(&input, &result);
                    self.initial_sync.assessed(
                        &input,
                        &result,
                        self.capture_epoch.load(std::sync::atomic::Ordering::SeqCst),
                        &self.blockers,
                    );
                }
                Command::Capture(source, epoch) => {
                    let _update = self.coordinator.begin(Phase::SourceUpdate, None);
                    self.record_capture(source, epoch);
                }
                Command::RetryVerification => self.retry_verification(),
                Command::CompareAgain(item, reply) => {
                    let result = self.compare_again(&item).await;
                    let _ = reply.send(result);
                }
                Command::Dismiss(item, reply) => {
                    let _ = reply.send(self.dismiss(&item));
                }
                Command::RoundCompleted(round) => {
                    self.initial_sync.seal(round.source, round.epoch.is_some());
                    let complete = round.epoch.is_some();
                    // The first pass and what follows it count on complete deliveries.
                    let view = round.view.filter(|_| {
                        self.initial_sync.phase == initial_sync::Phase::Normal
                            && !self.recovery_failed
                    });
                    self.ledger.completed(view, &round.members);
                    self.reconciliation.complete(round);
                    if complete {
                        // Forget items that left both replicas' latest rounds, so the
                        // fingerprints stay bounded by the scope without a size cap.
                        let reconciliation = &self.reconciliation;
                        self.unchanged
                            .retain(|id, _| reconciliation.retains_item(id));
                    }
                    self.reconcile_pending();
                    self.settle();
                }
                Command::Source(source, scanning, issue) => {
                    if !scanning && issue.is_some() {
                        self.record_capture(source, None);
                    }
                    if source == Source::Remote
                        && issue.is_none()
                        && self.active_items.is_empty()
                        && (self.recovery_failed
                            || self.blockers.any_kind(&[
                                SynchronizationIssueKind::RecoveryRequired,
                                SynchronizationIssueKind::TrashRecoveryRequired,
                            ]))
                    {
                        self.recover_pending().await;
                    }
                    let source_update = self.coordinator.begin(Phase::SourceUpdate, None);
                    self.sources.insert(source, issue);
                    if scanning {
                        self.scanning_sources.insert(source);
                    } else {
                        self.scanning_sources.remove(&source);
                    }
                    drop(source_update);
                    if self.refreshing_confirmed_update()
                        && !self.recovery_failed
                        && self.blockers.is_empty()
                        && (scanning
                            || (self.sources.len() == 2
                                && self.sources.values().all(Option::is_none)))
                    {
                        self.coordinator.update(self, None);
                        continue;
                    }
                    self.settle();
                }
            }
            self.advance_initial_sync();
            self.coordinator.update(self, None);
            // An item that needed nothing and left the functional frame as it was is not a
            // boundary: the supervisor's periodic sample publishes its journal entries,
            // instead of one full publication per unchanged item of every round.
            if quiet && Arc::ptr_eq(&frame, &self.coordinator.frame()) {
                continue;
            }
            if !self.coordinator.publish_boundary().await {
                break;
            }
        }
        files.close();
        while let Some(result) = tasks.join_next().await {
            let (flight, result) = result.expect("operation task failed during shutdown");
            let plan = self.complete_step(flight, result);
            self.finish_plan(plan);
        }
        while let Some(plan) = self.queued.pop_front() {
            self.finish_plan(plan);
        }
        self.audits.requests.clear();
        // Drain a choice already admitted before announcing worker termination.
        let gate = self.admission.clone();
        let _admission = gate.lock().await;
        self.publish(
            SynchronizationState::Stopped,
            SynchronizationActivity::None,
            None,
            None,
            None,
        );
    }
    /// Releases the items that wait for a recovery the Inventory no longer asks for. An item can
    /// be seen at a new path while its operation still runs, and that operation may then end
    /// without an effect: nothing is left to recover, and nobody else would release it.
    fn release_ended_recoveries(&mut self, results: &[operations::models::RecoveryResult]) -> bool {
        // A record that could not be written leaves the ones after it out of the results.
        if results.iter().any(|result| {
            result
                .inventory_write
                .as_ref()
                .is_none_or(|receipt| receipt.status != WriteStatus::Written)
        }) {
            return false;
        }
        let ended: Vec<_> = self
            .blockers
            .with_kinds(&[
                SynchronizationIssueKind::RecoveryRequired,
                SynchronizationIssueKind::TrashRecoveryRequired,
            ])
            .map(|(_, (item, _))| item)
            // Results name their items by identity. Lock files are left out of them on purpose.
            .filter(|item| item.item_id.is_some())
            .filter(|item| !results.iter().any(|result| same_item(&result.item, item)))
            .filter(|item| {
                !item
                    .local_path
                    .as_deref()
                    .is_some_and(crate::projections::libreoffice_lock_path)
            })
            .cloned()
            .collect();
        for item in &ended {
            self.release(item);
        }
        if !ended.is_empty() {
            let epoch = epochs::advance(&self.capture_epoch, &self.remote_epoch, true);
            self.wait_for_refresh(epoch);
            self.local_refresh.notify_one();
            self.remote_refresh.notify_one();
        }
        !ended.is_empty()
    }
    /// Retry observation-based recovery when the remote source returns; no blind command replay.
    async fn recover_pending(&mut self) {
        let checking = |item| {
            self.publish(
                SynchronizationState::Running,
                SynchronizationActivity::Recovering,
                Some(item),
                None,
                None,
            );
        };
        let recovery = self.coordinator.begin(Phase::Recovery, None);
        let results = self
            .operation_activities
            .observe_with_context(
                ActivityContext {
                    parent: Some(recovery.identity.clone()),
                    correlation: None,
                },
                self.operator.recover_with(&checking),
            )
            .await;
        drop(recovery);
        match results {
            Ok(results) => {
                let ended = self.release_ended_recoveries(&results);
                let changed = self.recovery_failed || ended || !results.is_empty();
                self.recovery_failed = false;
                for result in results {
                    let confirmed = result.assessment.outcome
                        != operations::models::ExecutionEffect::Unknown
                        && result
                            .inventory_write
                            .as_ref()
                            .is_some_and(|r| r.status == WriteStatus::Written);
                    if confirmed {
                        self.release(&result.item);
                        let epoch = epochs::advance(&self.capture_epoch, &self.remote_epoch, true);
                        self.wait_for_refresh(epoch);
                        self.local_refresh.notify_one();
                        self.remote_refresh.notify_one();
                    } else {
                        let interruption = SynchronizationInterruption {
                            activity: activity(result.action),
                            reason: result.assessment.issue.map(uncertainty),
                        };
                        self.block(
                            result.item.clone(),
                            issue(
                                match result.action {
                                    OperationAction::RemoveLocal | OperationAction::TrashRemote => {
                                        SynchronizationIssueKind::TrashRecoveryRequired
                                    }
                                    _ => SynchronizationIssueKind::RecoveryRequired,
                                },
                                false,
                            ),
                        );
                        self.interrupted(&result.item, interruption);
                    }
                }
                if changed {
                    self.settle();
                }
            }
            Err(_) => {
                self.recovery_failed = true;
                self.settle();
            }
        }
    }
    /// Whether `file` was assembled from older captures than a File already received.
    ///
    /// Each source delivers its rounds on its own, so a view assembled before the other
    /// source's newest capture can arrive after the view that includes it. That newer view
    /// has every item of the scope. Analyzing the older File would replace a verdict with one
    /// from evidence that no longer holds, and since unchanged reads are not delivered again,
    /// nothing would correct it.
    fn superseded(&mut self, file: &File) -> bool {
        let captures = (
            file.observations.local_generation,
            file.observations.remote_generation,
        );
        if captures == (None, None) {
            return false;
        }
        let newest = (
            self.received.0.max(captures.0),
            self.received.1.max(captures.1),
        );
        self.received = newest;
        captures != newest
    }
    fn advance_initial_sync(&mut self) {
        let epoch = self.capture_epoch.load(std::sync::atomic::Ordering::SeqCst);
        if !self
            .reconciliation
            .current(epoch, epochs::remote_required(&self.remote_epoch, epoch))
        {
            return;
        }
        self.initial_sync.observed(epoch);
        if !self.initial_sync.ready() {
            return;
        }
        let next = epoch + 1;
        match self.initial_sync.complete(next) {
            Ok(deferred) => {
                if self.initial_sync.persistence_failed {
                    let scope = key(&SynchronizationItem {
                        item_id: None,
                        remote_id: None,
                        local_path: None,
                        display_name: None,
                    });
                    self.pending().remove(&scope);
                    self.blockers.remove(&scope);
                    self.initial_sync.persistence_failed = false;
                }
                for item in deferred {
                    if self
                        .pending()
                        .get(&item)
                        .is_some_and(|p| p.issue.kind == SynchronizationIssueKind::Deferred)
                    {
                        self.pending().remove(&item);
                        self.blockers.remove(&item);
                    }
                }
                let next = epochs::advance(&self.capture_epoch, &self.remote_epoch, true);
                self.initial_sync.phase = initial_sync::Phase::Reconcile(next);
                self.wait_for_refresh(next);
                self.local_refresh.notify_one();
                self.remote_refresh.notify_one();
                self.settle();
            }
            Err(()) => {
                self.initial_sync.persistence_failed = true;
                self.block(
                    SynchronizationItem {
                        item_id: None,
                        remote_id: None,
                        local_path: None,
                        display_name: None,
                    },
                    issue(SynchronizationIssueKind::OperationFailed, true),
                );
            }
        }
    }

    fn reconcile_pending(&mut self) {
        let pending = self.coordinator.pending();
        self.reconciliation.retain_ambiguities(&pending);
        drop(pending);
        if self.recovery_failed
            || self.blockers.any_kind(&[
                SynchronizationIssueKind::RecoveryRequired,
                SynchronizationIssueKind::TrashRecoveryRequired,
            ])
        {
            return;
        }
        let epoch = self
            .capture_epoch
            .load(std::sync::atomic::Ordering::SeqCst)
            .max(self.refresh_after.unwrap_or(0))
            .max(self.affected.latest_epoch());
        let remote = epochs::remote_required(&self.remote_epoch, epoch);
        if !self.reconciliation.current(epoch, remote) {
            return;
        }
        // Empty scopes may have no File left to discharge the post-operation observation gate.
        self.affected.advance(epoch);
        self.refresh_after = None;
        self.refresh_wait = None;
        let obsolete = self
            .pending()
            .iter()
            .filter(|(_, wait)| self.reconciliation.obsolete(wait, epoch, remote))
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in obsolete {
            self.pending().remove(&key);
            self.blockers.remove(&key);
            self.retries.resolved(&key);
            self.dismissed.forget(&key);
        }
    }
    fn record_capture(&mut self, source: Source, epoch: Option<u64>) {
        self.reconciliation.invalidate(source);
        match epoch {
            Some(epoch) => {
                self.complete_captures.insert(source, epoch);
                #[cfg(test)]
                if self.outdating.load(std::sync::atomic::Ordering::SeqCst) {
                    epochs::advance(&self.capture_epoch, &self.remote_epoch, true);
                }
            }
            None => {
                self.audits.last = None;
                self.complete_captures.remove(&source);
            }
        }
        self.status.send_if_modified(|status| {
            if status.verification.is_none() {
                return false;
            }
            let verification = self.verification();
            if status.verification == Some(verification) {
                return false;
            }
            status.verification = Some(verification);
            status.updated_at = timestamp();
            true
        });
    }

    fn verification(&self) -> SynchronizationVerification {
        let required = self
            .affected
            .latest_epoch()
            .max(self.refresh_after.unwrap_or(0));
        let remote = epochs::remote_required(&self.remote_epoch, required);
        let read = |source| {
            self.complete_captures.get(&source).is_some_and(|epoch| {
                *epoch
                    >= match source {
                        Source::Local => required,
                        Source::Remote => remote,
                    }
            })
        };
        SynchronizationVerification {
            local_read: read(Source::Local),
            remote_read: read(Source::Remote),
        }
    }

    fn publish(
        &self,
        state: SynchronizationState,
        activity: SynchronizationActivity,
        item: Option<SynchronizationItem>,
        progress: Option<SynchronizationProgress>,
        issue: Option<SynchronizationIssue>,
    ) {
        self.status.send_modify(|previous| {
            let mut next = SynchronizationStatus {
                work: Default::default(),
                pending: None,
                account_id: self.config.roots.account_id.clone(),
                state,
                activity,
                current_item: item,
                current_operation: None,
                progress,
                verification: issue
                    .as_ref()
                    .is_some_and(|issue| {
                        issue.kind
                            == SynchronizationIssueKind::DeferredFor(
                                SynchronizationWait::FreshObservations,
                            )
                    })
                    .then(|| self.verification()),
                issue,
                updated_at: timestamp(),
            };
            next.work = previous.work.clone();
            next.pending = self.published_wait();
            if next.state == SynchronizationState::Stopped {
                next.work = SynchronizationWork::default();
                next.pending = None;
            }
            *previous = next;
        });
    }
    /// Published attention per item; the Coordinator shares it with item views.
    fn pending(&self) -> std::sync::MutexGuard<'_, item_map::ItemMap<SynchronizationPending>> {
        self.coordinator.pending()
    }
    /// The first blocked item, in item order, whose attention is a wait.
    fn published_wait(&self) -> Option<SynchronizationPending> {
        self.pending()
            .first_with_kinds(
                &[
                    SynchronizationIssueKind::Deferred,
                    SynchronizationIssueKind::DeferredFor(SynchronizationWait::LocalObservation),
                    SynchronizationIssueKind::PreconditionFailed,
                ],
                |key| self.blockers.contains_key(key),
            )
            .cloned()
    }
    fn publish_execution(
        &self,
        activity: SynchronizationActivity,
        item: &SynchronizationItem,
        operation: &SynchronizationOperation,
        completed: u64,
        total: u64,
    ) {
        self.status.send_modify(|previous| {
            let mut next = SynchronizationStatus {
                work: Default::default(),
                pending: None,
                account_id: self.config.roots.account_id.clone(),
                state: SynchronizationState::Running,
                activity,
                current_item: Some(item.clone()),
                current_operation: Some(operation.clone()),
                progress: Some(SynchronizationProgress { completed, total }),
                verification: (activity == SynchronizationActivity::Applying
                    && (self.refresh_after.is_some() || self.affected.pending()))
                .then(|| self.verification()),
                issue: None,
                updated_at: timestamp(),
            };
            next.work = previous.work.clone();
            next.pending = self.published_wait();
            if activity == SynchronizationActivity::Applying && next.verification.is_some() {
                let issue = issue(
                    SynchronizationIssueKind::DeferredFor(SynchronizationWait::FreshObservations),
                    true,
                );
                let since = previous
                    .pending
                    .as_ref()
                    .filter(|pending| {
                        same_item(&pending.item, item) && pending.issue.kind == issue.kind
                    })
                    .map_or_else(timestamp, |pending| pending.since);
                next.pending = Some(SynchronizationPending {
                    item: item.clone(),
                    issue,
                    since,
                    missing: Vec::new(),
                    interruption: None,
                });
            }

            if next.state == SynchronizationState::Stopped {
                next.work = SynchronizationWork::default();
                next.pending = None;
            }
            *previous = next;
        });
    }
    /// Explains the recovery that `item` waits for.
    fn interrupted(&mut self, item: &SynchronizationItem, what: SynchronizationInterruption) {
        let mut pending = self.pending();
        let waiting = pending
            .matching(item)
            .find(|pending| {
                matches!(
                    pending.issue.kind,
                    SynchronizationIssueKind::RecoveryRequired
                        | SynchronizationIssueKind::TrashRecoveryRequired
                )
            })
            .cloned();
        if let Some(mut waiting) = waiting {
            waiting.interruption = Some(what);
            pending.insert(key(&waiting.item), waiting);
        }
    }
    /// Ends every problem and wait of an item that needs nothing else.
    fn release(&mut self, item: &SynchronizationItem) {
        self.blockers.remove_matching(item);
        self.pending().remove_matching(item);
        self.dismissed.forget(item);
    }
    fn block(&mut self, mut item: SynchronizationItem, mut issue: SynchronizationIssue) {
        self.reconciliation.forget_unbound_ambiguity(&item);
        // An older/incomplete envelope cannot withdraw a durable conflict merely
        // because it cannot compare current replicas. Only conclusive analysis or
        // a verified receipt may retire that attention; preserve its original age.
        if pending::transient(issue.kind) {
            if let Some((_, existing)) = self
                .blockers
                .matching(&item)
                .find(|(_, existing)| existing.kind == SynchronizationIssueKind::Conflict)
            {
                issue = existing.clone();
            }
        }
        let previous = self
            .pending()
            .matching(&item)
            .find(|pending| pending.issue.kind == issue.kind)
            .cloned();
        // A path-only observation must not replace an already known durable owner.
        if item.item_id.is_none() && item.remote_id.is_none() {
            if let Some(previous) = &previous {
                if previous.item.item_id.is_some() || previous.item.remote_id.is_some() {
                    item = previous.item.clone();
                }
            }
        }
        self.pending().remove_matching(&item);
        self.pending().insert(
            key(&item),
            SynchronizationPending {
                item: item.clone(),
                issue: issue.clone(),
                since: previous
                    .as_ref()
                    .map_or_else(timestamp, |pending| pending.since),
                interruption: previous.as_ref().and_then(|pending| pending.interruption),
                missing: previous.map_or_else(Vec::new, |pending| pending.missing),
            },
        );
        self.blockers.remove_matching(&item);
        self.dismissed.blocked(&item, &issue);
        // A link is reported, but the account does not wait for it.
        if !crate::synchronization::skipped(&item, &issue) {
            self.blockers.insert(key(&item), (item, issue));
        }
    }
    fn wait_for_refresh(&mut self, epoch: u64) {
        self.refresh_after = Some(epoch);
        self.refresh_wait
            .get_or_insert_with(|| crate::performance::Sample::begin("post_operation_wait"));
    }
    fn refreshing_confirmed_update(&self) -> bool {
        let status = self.status.borrow();
        (self.refresh_after.is_some() || self.affected.pending())
            && status.activity == SynchronizationActivity::Applying
            && status.current_operation.as_ref().is_some_and(|operation| {
                operation.updates_local_content
                    || operation.updates_remote_content
                    || operation.newly_observed_remote
                    || operation.newly_observed_local
                    || operation.rename.is_some()
                    || operation.movement.is_some()
                    || operation.directory_creation.is_some()
                    || operation.workspace_shortcut.is_some()
                    || operation.trash.is_some()
            })
    }
    /// Whether a synchronized item is missing from this folder of the service without being in the
    /// trash, and its local copy may follow it without losing anything. A provider that cannot
    /// name the way to the top of the account reports such an item as unknown.
    fn left_the_scope(&self, file: &File) -> bool {
        use crate::models::FileState;
        matches!(
            file.remote.state,
            FileState::OutsideScope | FileState::Unknown
        ) && self.config.trash_propagation_authorized
            && preferences::allowed(self.config.preferences, OperationAction::RemoveLocal)
            && file.baseline.state == crate::inventory::models::BaselineState::Synced
            && file.observations.local_coverage == ObservationCoverage::Complete
            && file.observations.remote_coverage == ObservationCoverage::Complete
            && file.baseline.local.as_ref().is_some_and(|known| {
                known.state == FileState::Present
                    && (file.local.state == FileState::Absent
                        || file.local.state == FileState::Present
                            && crate::evidence::trash_local_matches(&file.local, known))
            })
    }
    fn wait_for_folder(&mut self, item: SynchronizationItem) {
        self.stall.deliberate(key(&item));
        self.block(
            item,
            issue(
                SynchronizationIssueKind::DeferredFor(SynchronizationWait::OtherFolder),
                true,
            ),
        );
    }
    fn read_both(&self) {
        epochs::advance(&self.capture_epoch, &self.remote_epoch, true);
        self.local_refresh.notify_one();
        self.remote_refresh.notify_one();
    }
    fn settle(&self) {
        if !self.active_items.is_empty() {
            self.coordinator.update(self, None);
            return;
        }
        let _evaluation = self.coordinator.begin(Phase::Evaluation, None);
        self.coordinator.update(self, None);
        if self.recovery_failed {
            self.publish(
                SynchronizationState::Waiting,
                SynchronizationActivity::None,
                None,
                None,
                Some(issue(SynchronizationIssueKind::RecoveryRequired, false)),
            );
            return;
        }
        if let Some(issue) = self
            .sources
            .values()
            .flatten()
            .find(|issue| is_failure(issue.kind))
        {
            self.publish(
                SynchronizationState::Failed,
                SynchronizationActivity::Observing,
                None,
                None,
                Some(issue.clone()),
            );
            return;
        }

        let noticed = |(_, (item, issue)): &(&SynchronizationItem, &(_, _))| {
            !self.dismissed.contains(item, issue)
        };
        if let Some((_, (item, issue))) = self
            .blockers
            .with_kinds(&[
                SynchronizationIssueKind::InvalidInput,
                SynchronizationIssueKind::OperationFailed,
                SynchronizationIssueKind::WorkerFailed,
            ])
            .filter(noticed)
            .min_by_key(|(key, _)| *key)
            .or_else(|| {
                self.blockers
                    .with_kinds(&[
                        SynchronizationIssueKind::TrashRefused,
                        SynchronizationIssueKind::TrashRecoveryRequired,
                        SynchronizationIssueKind::RecoveryRequired,
                    ])
                    .filter(noticed)
                    .min_by_key(|(key, _)| *key)
            })
            .or_else(|| self.blockers.iter().find(noticed))
        {
            self.publish(
                if is_failure(issue.kind) {
                    SynchronizationState::Failed
                } else {
                    SynchronizationState::Waiting
                },
                SynchronizationActivity::None,
                Some(item.clone()),
                None,
                Some(issue.clone()),
            );
        } else if let Some(source) = self.scanning_sources.iter().next() {
            self.publish(
                SynchronizationState::Running,
                match source {
                    Source::Local => SynchronizationActivity::Scanning,
                    Source::Remote => SynchronizationActivity::ScanningRemote,
                },
                None,
                None,
                None,
            );
        } else if let Some(issue) = self.sources.values().flatten().next() {
            self.publish(
                if is_failure(issue.kind) {
                    SynchronizationState::Failed
                } else {
                    SynchronizationState::Waiting
                },
                SynchronizationActivity::Observing,
                None,
                None,
                Some(issue.clone()),
            );
        } else if !self.sources.is_empty() && self.sources.len() < 2 {
            self.publish(
                SynchronizationState::Waiting,
                SynchronizationActivity::Observing,
                None,
                None,
                None,
            );
        } else if !self.blockers.is_empty() {
            // Only notices that were put aside remain; their items still wait.
            self.publish(
                SynchronizationState::Waiting,
                SynchronizationActivity::None,
                None,
                None,
                None,
            );
        } else if !self.refreshing_confirmed_update() {
            self.publish(
                SynchronizationState::Idle,
                SynchronizationActivity::None,
                None,
                None,
                None,
            );
        }
    }
    #[cfg(test)]
    async fn process(&mut self, file: File) -> ProcessingOutcome {
        let mut outcome = self.process_correlated(Arc::new(file), None).await;
        while let Some(plan) = self.queued.pop_front() {
            match self.next_step(plan).await {
                Ok(flight) => {
                    let result = self
                        .operation_activities
                        .observe_with_context(
                            flight.context.clone(),
                            self.operator
                                .execute_controlled(flight.request.clone(), flight.guard.clone()),
                        )
                        .await;
                    let plan = self.complete_step(flight, result);
                    self.queued.push_front(plan);
                }
                Err(plan) => outcome = self.finish_plan(*plan),
            }
        }
        outcome
    }

    async fn process_correlated(
        &mut self,
        mut file: Arc<File>,
        correlation: Option<CorrelationReference>,
    ) -> ProcessingOutcome {
        self.consent.observe(&file);
        let restore_deletion = (file.local.state == crate::models::FileState::Absent
            || file.remote.state == crate::models::FileState::Absent)
            .then(|| {
                self.consent.restores(&file).or_else(|| {
                    file.pending_operations
                        .iter()
                        .filter(|p| p.state != crate::inventory::models::OperationState::Confirmed)
                        .find_map(|p| {
                            p.recovery
                                .as_ref()
                                .and_then(|r| r.command.deletion_refusal.clone())
                        })
                })
            })
            .flatten()
            .map(Arc::new);
        self.consent.follow(&file, restore_deletion.is_some());
        // Copy the shared File only when the worker's own facts change it.
        if file.environment.restore_deletion != restore_deletion {
            Arc::make_mut(&mut file).environment.restore_deletion = restore_deletion;
        }
        let _sample = crate::performance::Sample::begin("process");
        let item = SynchronizationItem {
            item_id: file.identity.item_id.clone(),
            local_path: file.local.path.clone(),
            display_name: [&file.local.name, &file.remote.name]
                .into_iter()
                .find_map(|name| match name {
                    Evidence::Known(name) if !name.is_empty() => Some(name.clone()),
                    _ => None,
                }),
            remote_id: file.identity.remote_id.clone(),
        };
        if self
            .active_items
            .iter()
            .any(|active| same_item(active, &item))
        {
            crate::performance::event("process_defer", "active_item");
            return ProcessingOutcome {
                decision: DecisionStatus::Defer,
                results: Vec::new(),
            };
        }
        let mut outcome = ProcessingOutcome {
            decision: DecisionStatus::InvalidInput,
            results: Vec::new(),
        };
        let admission = self
            .coordinator
            .begin(Phase::Admission, correlation.clone());
        if file.identity.account_id != self.config.roots.account_id
            || file.identity.sync_root_id != self.config.sync_root_id
            || file.environment.local_root.0 != self.config.roots.local_root
            || file.environment.remote_root_id != self.config.roots.remote_root_id
        {
            self.block(item, issue(SynchronizationIssueKind::InvalidInput, false));
            drop(admission);
            self.settle();
            return outcome;
        }
        // A superseded queued observation is not a new synchronization condition.
        // Reobserve it without replacing current work by a wait at its old path.
        let forgotten = file.identity.item_id.as_ref();
        if forgotten.is_some_and(|item| self.forgotten.contains(item))
            || !self.observations.guard(&file).observed_current()
        {
            outcome.decision = DecisionStatus::Defer;
            crate::performance::event("process_defer", "stale_observation");
            // The newer observation is already captured; the next local round delivers the
            // item again with the newest evidence of both sources. A new remote round is
            // needed only when the remote evidence is not complete.
            self.local_refresh.notify_one();
            if file.observations.remote_coverage != ObservationCoverage::Complete {
                self.remote_refresh.notify_one();
            }
            return outcome;
        }
        if file.environment.on_demand != self.on_demand.load(std::sync::atomic::Ordering::Acquire) {
            self.block(
                item,
                issue(
                    SynchronizationIssueKind::DeferredFor(SynchronizationWait::FreshObservations),
                    true,
                ),
            );
            outcome.decision = DecisionStatus::Defer;
            crate::performance::event("process_defer", "on_demand_mismatch");
            drop(admission);
            self.settle();
            return outcome;
        }
        if !self.initial_sync.admit(&file, &item) {
            self.block(item, issue(SynchronizationIssueKind::Deferred, true));
            outcome.decision = DecisionStatus::Defer;
            crate::performance::event("process_defer", "initial_sync");
            drop(admission);
            self.settle();
            return outcome;
        }
        if self.recovery_failed
            || self.blockers.matching(&item).any(|(_, issue)| {
                matches!(
                    issue.kind,
                    SynchronizationIssueKind::RecoveryRequired
                        | SynchronizationIssueKind::TrashRecoveryRequired
                )
            })
        {
            outcome.decision = DecisionStatus::Defer;
            crate::performance::event("process_defer", "recovery");
            drop(admission);
            self.settle();
            return outcome;
        }
        let complete_epoch = match (
            file.observations.local_epoch,
            file.observations.remote_epoch,
            file.observations.local_coverage,
            file.observations.remote_coverage,
        ) {
            (
                Some(local),
                Some(remote),
                ObservationCoverage::Complete,
                ObservationCoverage::Complete,
            ) => Some(local.min(remote)),
            _ => None,
        };
        {
            let _sample = crate::performance::Sample::begin("post_operation_gate_check");
            if self
                .refresh_after
                .is_some_and(|epoch| complete_epoch.is_none_or(|seen| seen < epoch))
                || !self.affected.current(&file, complete_epoch)
            {
                outcome.decision = DecisionStatus::Defer;
                crate::performance::event("process_defer", "refresh_gate");
                if self.refreshing_confirmed_update() {
                    return outcome;
                }
                // Invalidated input is disposable work, not a new item-level wait.
                // The existing refresh horizon already prevents convergence and
                // current captures will derive any still necessary intent.
                drop(admission);
                self.settle();
                return outcome;
            }
            if let Some(epoch) = self.refresh_after.take() {
                self.affected.advance(epoch);
                self.refresh_wait = None;
            }
        }
        if (file.initial_association_authorized && !self.config.initial_association_authorized)
            || (file.environment.trash_propagation_authorized
                && !self.config.trash_propagation_authorized)
        {
            let file = Arc::make_mut(&mut file);
            file.initial_association_authorized &= self.config.initial_association_authorized;
            file.environment.trash_propagation_authorized &=
                self.config.trash_propagation_authorized;
        }
        if !self.retries.ready(&item, &file, std::time::Instant::now()) {
            outcome.decision = DecisionStatus::Defer;
            crate::performance::event("process_defer", "retry_backoff");
            drop(admission);
            self.settle();
            return outcome;
        }
        if file.environment.misplaced && self.operator.follow_files(&file).await.is_ok() {
            self.release(&item);
            self.read_both();
            drop(admission);
            outcome.decision = DecisionStatus::Defer;
            self.settle();
            return outcome;
        }
        if let Some(id) = &file.identity.item_id {
            if self
                .unchanged
                .get(id)
                .is_some_and(|old| *old == decision_fingerprint(&file))
            {
                let _sample = crate::performance::Sample::begin("analysis_reuse");
                self.release(&item);
                admission.dismiss();
                self.settle();
                outcome.decision = DecisionStatus::NoOp;
                return outcome;
            }
            self.unchanged.remove(id);
        }
        self.publish(
            SynchronizationState::Running,
            SynchronizationActivity::Analyzing,
            Some(item.clone()),
            None,
            None,
        );
        drop(admission);
        let dispatch = self
            .coordinator
            .begin(Phase::AnalysisDispatch, correlation.clone());
        let (decision, analysis) = self.analyzer_activities.analyze(
            &file,
            item.clone(),
            ActivityContext {
                parent: Some(dispatch.identity.clone()),
                correlation,
            },
        );
        drop(dispatch);
        let correlation = analysis.as_ref().map(|analysis| analysis.correlation());
        if let Some(analysis) = analysis {
            self.status.send_modify(|status| {
                status.work.analysis = Some(SynchronizationAnalysis {
                    item: analysis.analysis.item.display.clone(),
                    kind: analysis.analysis.item.kind,
                    origin: analysis.analysis.item.origin,
                    analyzed_items: analysis.completed_count,
                });
            });
        }
        outcome.decision = decision.status;
        if crate::performance::enabled() {
            crate::performance::event(
                "decision",
                (
                    decision.status,
                    file.local.state,
                    file.remote.state,
                    decision
                        .validation
                        .checks
                        .iter()
                        .map(|check| (&check.code, check.status))
                        .collect::<Vec<_>>(),
                ),
            );
        }
        if file.environment.restore_deletion.is_none()
            && !self.config.preferences.propagate_deletions
            && preferences::preserves_deletion(&file)
        {
            self.release(&item);
            outcome.decision = DecisionStatus::NoOp;
            self.settle();
            return outcome;
        }
        if decision.status == DecisionStatus::NoOp {
            self.retries.resolved(&item);
        }
        if decision.status == DecisionStatus::NoOp && complete_epoch.is_some() {
            if let Some(id) = &file.identity.item_id {
                self.unchanged
                    .insert(id.clone(), decision_fingerprint(&file));
            }
        }
        // What moved to another folder ended here. If it comes back changed it is a new item, and
        // the deleted copy, which stays in the trash of the service, is not a version of it.
        if self.consent.neighbors.get().is_some()
            && matches!(
                decision.status,
                DecisionStatus::Conflict | DecisionStatus::Defer
            )
            && came_back_changed(&file)
        {
            if let Ok(items) = self.operator.end_deleted(&file).await {
                self.forgotten.extend(items);
                self.release(&item);
                self.read_both();
                outcome.decision = DecisionStatus::Defer;
                self.settle();
                return outcome;
            }
        }
        if decision.status == DecisionStatus::Conflict
            && (file
                .prior_conflict
                .as_ref()
                .is_none_or(|conflict| conflict.resolved)
                || crate::conflicts::resolvable(&file.local, &file.remote))
        {
            // Ambiguous Inventory lookup can produce an anonymous local candidate while an
            // ancestor is being relocated. Preserve conflict attention, but no unique pair
            // exists to bind a new durable record. Complete normalized rounds own its lifetime.
            if file.inventory_lookup == crate::inventory::models::InventoryLookupStatus::Ambiguous
                && file.identity.item_id.is_none()
                && file.identity.remote_id.is_none()
                && file.association_candidates.is_empty()
                && file.prior_conflict.is_none()
            {
                self.block(
                    item.clone(),
                    issue(SynchronizationIssueKind::Conflict, false),
                );
                if self.pending().contains_key(&key(&item)) {
                    self.reconciliation.track_unbound_ambiguity(&item);
                }
                self.settle();
                return outcome;
            }
            let attributes = decision.conflict_attributes();
            let reason = if attributes.is_empty() {
                decision.reason.clone()
            } else {
                attributes.join(", ")
            };
            // Publish the Analyzer's known conflict before its durable write can
            // become externally visible. Progress coalescing must not hide this
            // functional boundary while observers continue producing rounds.
            self.block(
                item.clone(),
                issue(SynchronizationIssueKind::Conflict, false),
            );
            self.coordinator.update(self, None);
            let coordination = self
                .coordinator
                .begin(Phase::ConflictPersistence, correlation.clone());
            if !self.coordinator.publish_boundary().await {
                return outcome;
            }
            let result = self
                .operation_activities
                .observe_with_context(
                    ActivityContext {
                        parent: Some(coordination.identity.clone()),
                        correlation: correlation.clone(),
                    },
                    self.operator.record_conflict(&file, reason),
                )
                .await;
            drop(coordination);
            if let Err(error) = result {
                if error.code == OperatorErrorKind::ObservationInvalidated {
                    self.retries
                        .failed(&item, &file, true, std::time::Instant::now());
                    crate::performance::event(
                        "conflict_record_invalidated",
                        (file.local.state, file.remote.state),
                    );
                    // OCC rejected a metadata intent, not the known conflict.
                    // Derive a fresh record from current evidence without losing attention.
                    // Without an identity no record can hold it, so it ends with its path: the
                    // file may already have returned to the name it had.
                    if item.item_id.is_none()
                        && item.remote_id.is_none()
                        && self.pending().contains_key(&key(&item))
                    {
                        self.reconciliation.track_unbound_ambiguity(&item);
                    }
                    self.local_refresh.notify_one();
                    self.remote_refresh.notify_one();
                    self.settle();
                    return outcome;
                }
                self.block(item, issue(SynchronizationIssueKind::OperationFailed, true));
                self.settle();
                return outcome;
            }
        }
        // A reading that began before the record of a departed item ended still names the item.
        if self.consent.neighbors.get().is_some() && departed(&file) {
            self.release(&item);
            outcome.decision = DecisionStatus::NoOp;
            self.settle();
            return outcome;
        }
        // The service took the item out of this folder. Alone that proves nothing, but another
        // selected folder may have received it.
        if let Some(neighbors) = self
            .consent
            .neighbors
            .get()
            .filter(|_| self.left_the_scope(&file))
            .cloned()
        {
            match neighbors
                .departure(file.clone(), OperationAction::RemoveLocal)
                .await
            {
                neighbors::Departure::Moved => {
                    let guard = self.observations.guard(&file).outside_the_scope();
                    match self.operator.depart(&file, guard).await {
                        Ok(items) => {
                            self.forgotten.extend(items);
                            self.release(&item);
                            self.read_both();
                        }
                        // A folder waits for what is inside, and a changed file for its news.
                        Err(_) => self.wait_for_folder(item),
                    }
                    outcome.decision = DecisionStatus::Defer;
                    self.settle();
                    return outcome;
                }
                neighbors::Departure::Unsettled => {
                    self.wait_for_folder(item);
                    outcome.decision = DecisionStatus::Defer;
                    self.settle();
                    return outcome;
                }
                neighbors::Departure::Unrelated | neighbors::Departure::Keep => {}
            }
        }
        if decision.status != DecisionStatus::Ready
            && !(decision.status == DecisionStatus::Adopt
                && decision.execution.status == ExecutionStatus::Executable
                && !decision.operations.is_empty())
        {
            let blocker = match decision.status {
                DecisionStatus::NoOp => None,
                DecisionStatus::Adopt => Some(SynchronizationIssueKind::AdoptionRequired),
                DecisionStatus::Conflict => Some(SynchronizationIssueKind::Conflict),
                DecisionStatus::InvalidInput => Some(SynchronizationIssueKind::InvalidInput),
                DecisionStatus::Unsupported => Some(SynchronizationIssueKind::Unsupported(
                    file.environment.projection_issue,
                )),
                _ => Some(if decision.trash_tree_blocked() {
                    SynchronizationIssueKind::TrashRefused
                } else if decision
                    .validation
                    .checks
                    .iter()
                    .any(|check| check.code == "operation.pending")
                {
                    if file.pending_operations.iter().any(|op| {
                        op.state == crate::inventory::models::OperationState::AppliedUnconfirmed
                            && matches!(
                                op.action,
                                OperationAction::RemoveLocal | OperationAction::TrashRemote
                            )
                    }) {
                        SynchronizationIssueKind::TrashRecoveryRequired
                    } else {
                        SynchronizationIssueKind::RecoveryRequired
                    }
                } else {
                    let waits_for = |code| {
                        decision
                            .validation
                            .checks
                            .iter()
                            .any(|check| check.code == code)
                    };
                    match (
                        waits_for("observation.local_absence"),
                        waits_for("observation.remote_absence"),
                    ) {
                        (true, true) => SynchronizationIssueKind::DeferredFor(
                            SynchronizationWait::CompleteObservations,
                        ),
                        (true, false) => SynchronizationIssueKind::DeferredFor(
                            SynchronizationWait::LocalObservation,
                        ),
                        (false, true) => SynchronizationIssueKind::DeferredFor(
                            SynchronizationWait::RemoteObservation,
                        ),
                        _ if decision.changeset.status == analyzer::ComparisonStatus::Blocked
                            && file.baseline.state
                                == crate::inventory::models::BaselineState::Synced =>
                        {
                            SynchronizationIssueKind::DeferredFor(item_verification(
                                &file,
                                &decision.changeset,
                            ))
                        }
                        _ => SynchronizationIssueKind::Deferred,
                    }
                }),
            };
            if let Some(blocker) = blocker {
                // Without permission to propagate it, a deletion waits for as long as it lasts.
                if pending::transient(blocker)
                    && !self.config.trash_propagation_authorized
                    && file.baseline.state == crate::inventory::models::BaselineState::Synced
                    && [file.local.state, file.remote.state]
                        .contains(&crate::models::FileState::Absent)
                {
                    self.stall.deliberate(key(&item));
                }
                self.block(item.clone(), issue(blocker, false));
                let missing = missing_evidence(&decision.changeset);
                self.pending()
                    .update(&key(&item), |pending| pending.missing = missing);
            } else {
                self.release(&item);
            }
            self.settle();
            return outcome;
        }
        if decision.execution.status != ExecutionStatus::Executable
            || decision.operations.is_empty()
        {
            self.block(item, issue(SynchronizationIssueKind::InvalidInput, false));
            self.settle();
            return outcome;
        }
        let policy = self.config.preferences;
        if decision
            .operations
            .iter()
            .any(|op| !preferences::allowed_operation(policy, op))
        {
            self.release(&item);
            outcome.decision = DecisionStatus::NoOp;
            self.settle();
            return outcome;
        }
        let deletion = decision.operations.iter().map(|op| op.action).find(|op| {
            matches!(
                op,
                OperationAction::TrashRemote | OperationAction::RemoveLocal
            )
        });
        let mut moved = false;
        if let (Some(neighbors), Some(action)) = (self.consent.neighbors.get().cloned(), deletion) {
            match neighbors.departure(file.clone(), action).await {
                neighbors::Departure::Unrelated => {}
                neighbors::Departure::Moved => {
                    self.consent.withdraw(&file);
                    moved = true;
                }
                neighbors::Departure::Unsettled => {
                    self.consent.withdraw(&file);
                    self.wait_for_folder(item);
                    outcome.decision = DecisionStatus::Defer;
                    self.settle();
                    return outcome;
                }
                neighbors::Departure::Keep => {
                    self.consent.refuse(&file, action);
                    self.block(
                        item,
                        issue(SynchronizationIssueKind::DeletionDeclined, true),
                    );
                    outcome.decision = DecisionStatus::Defer;
                    self.read_both();
                    self.settle();
                    return outcome;
                }
            }
        }
        if let Some(neighbors) = self
            .consent
            .neighbors
            .get()
            .filter(|_| {
                decision
                    .operations
                    .iter()
                    .any(|op| op.action == OperationAction::CreateRemoteDirectory)
            })
            .cloned()
        {
            if neighbors.returning(file.clone()).await {
                self.wait_for_folder(item);
                outcome.decision = DecisionStatus::Defer;
                self.settle();
                return outcome;
            }
        }
        if policy.confirm_deletions
            && !moved
            && decision.operations.iter().any(|op| {
                matches!(
                    op.action,
                    OperationAction::TrashRemote | OperationAction::RemoveLocal
                ) && !self.consent.permits(&file, op.action)
            })
        {
            self.block(
                item,
                issue(
                    if self.consent.declined(&file) {
                        SynchronizationIssueKind::DeletionDeclined
                    } else {
                        SynchronizationIssueKind::DeletionConfirmation
                    },
                    false,
                ),
            );
            self.settle();
            return outcome;
        }
        // Partial or unavailable producers suspend dispatch, without changing Analyzer decisions.
        if !self.sources.is_empty()
            && (self.sources.len() < 2 || self.sources.values().any(Option::is_some))
        {
            self.block(
                item,
                issue(
                    SynchronizationIssueKind::DeferredFor(
                        SynchronizationWait::CompleteObservations,
                    ),
                    true,
                ),
            );
            self.settle();
            return outcome;
        }
        let Some(operations) = scheduler::order_operations(decision.operations) else {
            self.block(item, issue(SynchronizationIssueKind::InvalidInput, false));
            self.settle();
            return outcome;
        };
        // Admission is not proof that an unresolved conflict has been retired.
        // Keep that durable attention until refreshed confirmed facts discharge it.
        self.blockers.retain_matching(&item, |(_, issue)| {
            issue.kind == SynchronizationIssueKind::Conflict
        });
        self.pending().retain_matching(&item, |pending| {
            pending.issue.kind == SynchronizationIssueKind::Conflict
        });
        let total = operations.len() as u64;
        self.operation_counts.admitted += total;
        let dispatched = 0;
        let completed = Vec::new();
        let downloads_new_replica = operations
            .iter()
            .any(|op| op.action == OperationAction::Download);
        let uploads_new_replica = operations
            .iter()
            .any(|op| op.action == OperationAction::Upload);
        let registered_remote = false;
        let registered_local = false;
        let resources = scheduler::Resources::for_plan(&file, &operations, &self.observations);
        let remaining = operations.into_iter();
        self.active_items.insert(item.clone());
        self.queued.push_back(scheduler::ExecutionPlan {
            input: (*file).clone(),
            file: Arc::unwrap_or_clone(file),
            item,
            correlation,
            outcome: ProcessingOutcome {
                decision: outcome.decision,
                results: Vec::new(),
            },
            total,
            dispatched,
            completed,
            downloads_new_replica,
            uploads_new_replica,
            registered_remote,
            registered_local,
            remaining,
            resources,
            halted: false,
        });
        outcome
    }
}
/// Identifies the Analyzer's decision inputs of one item with 128 bits, so remembering that an
/// item needed no action costs a few bytes instead of a copy of the whole File. Hashes exactly the
/// fields `same_decision_input` compares; a collision would only skip one analysis of a changed
/// item until its next change (probability about 2^-64 per comparison).
fn decision_fingerprint(file: &File) -> u128 {
    use std::hash::{Hash, Hasher};
    let digest = |salt: u64| {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        salt.hash(&mut hasher);
        file.identity.hash(&mut hasher);
        file.registration_id.hash(&mut hasher);
        file.local.hash(&mut hasher);
        file.remote.hash(&mut hasher);
        file.baseline.hash(&mut hasher);
        file.environment.hash(&mut hasher);
        file.observations.local_coverage.hash(&mut hasher);
        file.observations.remote_coverage.hash(&mut hasher);
        file.inventory_lookup.hash(&mut hasher);
        file.inventory_revision.hash(&mut hasher);
        file.pending_operations.hash(&mut hasher);
        file.prior_conflict.hash(&mut hasher);
        file.initial_association_authorized.hash(&mut hasher);
        file.association_candidates.hash(&mut hasher);
        hasher.finish()
    };
    (u128::from(digest(0x5eed_0001)) << 64) | u128::from(digest(0x5eed_0002))
}

// Audit provenance advances independently of the Analyzer's decision inputs.
#[cfg(test)]
fn same_decision_input(a: &File, b: &File) -> bool {
    a.identity == b.identity
        && a.registration_id == b.registration_id
        && a.local == b.local
        && a.remote == b.remote
        && a.baseline == b.baseline
        && a.environment == b.environment
        && a.observations.local_coverage == b.observations.local_coverage
        && a.observations.remote_coverage == b.observations.remote_coverage
        && a.inventory_lookup == b.inventory_lookup
        && a.inventory_revision == b.inventory_revision
        && a.pending_operations == b.pending_operations
        && a.prior_conflict == b.prior_conflict
        && a.initial_association_authorized == b.initial_association_authorized
        && a.association_candidates == b.association_candidates
}

/// An item that is not in this folder on either side and has no record.
fn departed(file: &File) -> bool {
    use crate::models::FileState;
    file.identity.item_id.is_none()
        && file.inventory_lookup == crate::inventory::models::InventoryLookupStatus::NotFound
        && file.local.path.is_none()
        && file.local.state != FileState::Present
        && matches!(
            file.remote.state,
            FileState::OutsideScope | FileState::Unknown
        )
        && file.association_candidates.is_empty()
}

/// A file or folder whose deletion both sides had already confirmed is here again, but not as it
/// was: one that comes back unchanged to its place is taken out of the trash of the service. The
/// item is not known as present when something else took its place meanwhile.
fn came_back_changed(file: &File) -> bool {
    use crate::models::{Evidence, FileKind, FileState};
    let (Some(local), Some(remote)) = (&file.baseline.local, &file.baseline.remote) else {
        return false;
    };
    let read = match file.local.state {
        FileState::Present => {
            file.local.kind == Evidence::Known(FileKind::Directory)
                || matches!(file.local.checksum, Evidence::Known(_))
        }
        FileState::Unknown => {
            [
                file.observations.local_coverage,
                file.observations.remote_coverage,
            ] == [ObservationCoverage::Complete; 2]
        }
        _ => false,
    };
    file.identity.item_id.is_some()
        && file.environment.restore_deletion.is_none()
        && file.baseline.state == crate::inventory::models::BaselineState::Synced
        && read
        && crate::placeholder::descriptor(&file.local).is_none()
        && local.state == FileState::Absent
        && [&file.remote, remote].into_iter().all(|remote| {
            remote.state == FileState::Absent && remote.trashed == Evidence::Known(true)
        })
        && !crate::evidence::returned_after_deletion(&file.local, &file.remote, local, remote)
}

fn activity(action: OperationAction) -> SynchronizationActivity {
    match action {
        OperationAction::Upload | OperationAction::UpdateRemoteContent => {
            SynchronizationActivity::Uploading
        }
        OperationAction::Download
        | OperationAction::UpdateLocalContent
        | OperationAction::Materialize => SynchronizationActivity::Downloading,
        OperationAction::RenameRemote | OperationAction::RenameLocal => {
            SynchronizationActivity::Renaming
        }
        OperationAction::MoveRemote | OperationAction::MoveLocal => SynchronizationActivity::Moving,
        OperationAction::CreateLocalDirectory | OperationAction::CreateRemoteDirectory => {
            SynchronizationActivity::CreatingDirectory
        }
        OperationAction::RemoveLocal => SynchronizationActivity::TrashingLocal,
        OperationAction::TrashRemote => SynchronizationActivity::TrashingRemote,
        _ => SynchronizationActivity::Applying,
    }
}
fn uncertainty(issue: RecoveryIssue) -> SynchronizationUncertainty {
    use SynchronizationUncertainty as Why;
    match issue {
        RecoveryIssue::RemoteInconclusive
        | RecoveryIssue::TransferIncomplete
        | RecoveryIssue::TransferExpired
        | RecoveryIssue::ConditionalWritePending
        | RecoveryIssue::NotDispatched
        | RecoveryIssue::Cancelled => Why::Unconfirmed,
        RecoveryIssue::SourceChanged => Why::ItemChanged,
        RecoveryIssue::DestinationChanged => Why::DestinationChanged,
        RecoveryIssue::RootChanged | RecoveryIssue::ParentChanged => Why::FolderChanged,
        RecoveryIssue::MissingCommand
        | RecoveryIssue::UnsupportedAction
        | RecoveryIssue::ScopeMismatch
        | RecoveryIssue::InventoryConflict => Why::RecordMismatch,
    }
}
fn item_verification(file: &File, changeset: &analyzer::Changeset) -> SynchronizationWait {
    let (mut local, mut remote) = (false, false);
    for evidence in changeset.attributes.values() {
        local |= evidence.local.status == analyzer::ChangeStatus::Indeterminate;
        remote |= evidence.remote.status == analyzer::ChangeStatus::Indeterminate;
    }
    let source = match (local, remote) {
        (true, false) => SynchronizationVerificationSource::Local,
        (false, true) => SynchronizationVerificationSource::Remote,
        (true, true) => SynchronizationVerificationSource::Both,
        (false, false) => SynchronizationVerificationSource::Unspecified,
    };
    let confirmed_action = file
        .pending_operations
        .iter()
        .filter(|op| op.state == crate::inventory::models::OperationState::Confirmed)
        .max_by_key(|op| op.updated_at.unix_millis)
        .and_then(|op| match op.action {
            OperationAction::Download => Some(SynchronizationConfirmedAction::Download),
            OperationAction::Upload => Some(SynchronizationConfirmedAction::Upload),
            OperationAction::CreateLocalDirectory => {
                Some(SynchronizationConfirmedAction::CreateLocalDirectory)
            }
            OperationAction::CreateRemoteDirectory => {
                Some(SynchronizationConfirmedAction::CreateRemoteDirectory)
            }
            _ => None,
        });
    SynchronizationWait::ItemVerification {
        source,
        confirmed_action,
    }
}
fn issue(kind: SynchronizationIssueKind, retryable: bool) -> SynchronizationIssue {
    SynchronizationIssue { kind, retryable }
}
fn is_failure(kind: SynchronizationIssueKind) -> bool {
    matches!(
        kind,
        SynchronizationIssueKind::InvalidInput
            | SynchronizationIssueKind::OperationFailed
            | SynchronizationIssueKind::WorkerFailed
    )
}
pub(crate) fn timestamp() -> DateTime {
    DateTime {
        unix_millis: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(i64::MAX as u128) as i64,
    }
}
fn execution_id() -> Result<Id, ()> {
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|_| ())?;
    Ok(Id(bytes.iter().map(|byte| format!("{byte:02x}")).collect()))
}
#[cfg(test)]
mod tests;

fn key(item: &SynchronizationItem) -> SynchronizationItem {
    if item.item_id.is_some() {
        SynchronizationItem {
            item_id: item.item_id.clone(),
            local_path: None,
            display_name: None,
            remote_id: None,
        }
    } else if item.remote_id.is_some() {
        SynchronizationItem {
            item_id: None,
            local_path: None,
            display_name: None,
            remote_id: item.remote_id.clone(),
        }
    } else {
        SynchronizationItem {
            display_name: None,
            ..item.clone()
        }
    }
}

pub(crate) fn same_item(a: &SynchronizationItem, b: &SynchronizationItem) -> bool {
    if let (Some(a), Some(b)) = (&a.item_id, &b.item_id) {
        return a == b;
    }
    if let (Some(a), Some(b)) = (&a.remote_id, &b.remote_id) {
        return a == b;
    }
    matches!((&a.local_path,&b.local_path),(Some(a),Some(b)) if a==b)
}

fn missing_evidence(changeset: &analyzer::Changeset) -> Vec<SynchronizationMissingEvidence> {
    let mut missing = Vec::new();
    for (attribute, pair) in &changeset.attributes {
        let attribute = match attribute {
            analyzer::AttributeName::Existence => SynchronizationAttribute::Existence,
            analyzer::AttributeName::Kind => SynchronizationAttribute::Kind,
            analyzer::AttributeName::Content => SynchronizationAttribute::Content,
            analyzer::AttributeName::Name => SynchronizationAttribute::Name,
            analyzer::AttributeName::Parent => SynchronizationAttribute::Parent,
            analyzer::AttributeName::Trashed => SynchronizationAttribute::Trashed,
        };
        for (source, evidence) in [
            (SynchronizationVerificationSource::Local, &pair.local),
            (SynchronizationVerificationSource::Remote, &pair.remote),
        ] {
            if evidence.status == analyzer::ChangeStatus::Indeterminate {
                missing.push(SynchronizationMissingEvidence { source, attribute });
            }
        }
    }
    missing
}
