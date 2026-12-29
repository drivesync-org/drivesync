//! Consolidates one normalized observation with persisted facts into an Analyzer-ready file.

mod activity;
mod audit;
mod cache;
mod capture;
mod facts;
mod models;
mod records;
mod region;

use crate::{
    detectors::activity::ActivityGuard,
    detectors::observation::{
        LocalObservation, LocalObservationSource, Observation, ObservationCoverage,
        RemoteObservation,
    },
    inventory::{
        models::{Baseline, InventoryLookup, InventoryLookupStatus, LocalState, RemoteState},
        ActivityOrigin, Inventory, InventoryConfig,
    },
    models::{Evidence, FileIdentity, FileState, ObservationOrigin, Path, SyncRootId},
};
use activity::{Resource, Trace, Work};
use std::path::Component;

#[cfg(test)]
pub(crate) use capture::VERIFY_PARTS;
pub(crate) use capture::{Owed, RemoteRoundInputs, Round};
pub(crate) use facts::Members;
pub(crate) use models::{
    AssociationCandidate, ContextConfig, File, ItemSelector, Observations, PathRoot,
};
#[allow(unused_imports)]
// Environment is part of the File contract constructed by Context callers.
pub(crate) use models::{Environment, NameTrade};

/// Builds Analyzer input from one observation and its account-scoped persisted snapshot.
pub(crate) struct Context {
    on_demand: std::sync::atomic::AtomicBool,
    /// Whether files that were in the local folder before it was chosen may still stand for
    /// remote items. Every round then needs the whole scope.
    pairing: std::sync::atomic::AtomicBool,
    materializations: std::sync::Mutex<std::collections::BTreeSet<crate::models::ItemId>>,
    inventory: Inventory,
    config: ContextConfig,
    cache: std::sync::Mutex<cache::Cache>,
    captures: std::sync::Mutex<capture::Captures>,
    rounds: std::sync::Mutex<()>,
    pub(super) horizon: std::sync::Arc<std::sync::atomic::AtomicU64>,
    #[cfg(test)]
    pub(crate) scope_work: ScopeWork,
}

/// Test-only count of the scope-wide reads made by one Context.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct ScopeWork {
    pub(crate) assemblies: std::sync::atomic::AtomicU64,
    pub(crate) enumerations: std::sync::atomic::AtomicU64,
}
#[cfg(test)]
impl ScopeWork {
    fn record(&self, work: crate::performance::profile::Work) {
        use crate::performance::profile::Work;
        crate::performance::profile::work(work);
        match work {
            Work::ContextAssembly(_) => &self.assemblies,
            Work::InventoryEnumeration(_) => &self.enumerations,
        }
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    /// Assemblies and enumerations so far.
    pub(crate) fn counts(&self) -> (u64, u64) {
        (
            self.assemblies.load(std::sync::atomic::Ordering::SeqCst),
            self.enumerations.load(std::sync::atomic::Ordering::SeqCst),
        )
    }
}

impl Context {
    /// Opens the configured Inventory and binds this Context to one account and sync root.
    pub(crate) fn open(config: ContextConfig) -> Result<Self, ContextError> {
        let local_root: &PathRoot = &config.local_root;
        if !local_root.0.is_absolute()
            || config.account_id.0.trim().is_empty()
            || config.provider_id.0.trim().is_empty()
            || config.sync_root_id.0.trim().is_empty()
            || config.remote_root_id.0.trim().is_empty()
        {
            return Err(ContextError::InvalidConfiguration);
        }
        let inventory_config = InventoryConfig {
            directory: config.inventory_directory.clone(),
            account_id: config.account_id.clone(),
        };
        let inventory = match &config.inventory_activity {
            Some(inbox) => {
                Inventory::open_observed(inventory_config, inbox.clone(), ActivityOrigin::Detectors)
            }
            None => Inventory::open(inventory_config),
        }
        .map_err(|_| ContextError::InventoryUnavailable)?;
        Ok(Self {
            on_demand: std::sync::atomic::AtomicBool::new(config.on_demand),
            pairing: std::sync::atomic::AtomicBool::new(false),
            materializations: Default::default(),
            inventory,
            config,
            cache: std::sync::Mutex::new(cache::Cache::default()),
            captures: std::sync::Mutex::new(capture::Captures::default()),
            rounds: std::sync::Mutex::new(()),
            horizon: Default::default(),
            #[cfg(test)]
            scope_work: Default::default(),
        })
    }

    /// Consumes only normalized observations; a completed scope can recheck many known items.
    pub(super) fn consolidate_observed(
        &self,
        observation: Observation,
        owed: &Owed,
        activity: &ActivityGuard,
    ) -> Result<Round, ContextError> {
        self.consolidate_with(observation, owed, Trace::new(activity))
    }

    #[cfg(test)]
    pub(crate) fn consolidate(&self, observation: Observation) -> Result<Vec<File>, ContextError> {
        self.consolidate_with(observation, &Owed::Everything, Trace::default())
            .map(|round| {
                round
                    .files
                    .into_iter()
                    .map(std::sync::Arc::unwrap_or_clone)
                    .collect()
            })
    }

    fn consolidate_with(
        &self,
        observation: Observation,
        owed: &Owed,
        trace: Trace<'_>,
    ) -> Result<Round, ContextError> {
        let _sample = crate::performance::Sample::begin("context");
        match observation {
            Observation::Capture(capture) => self.build_capture_with(*capture, owed, trace),
            observation => self.build_with(observation, trace).map(|file| {
                let files = vec![std::sync::Arc::new(file)];
                Round {
                    members: Members::of(&files, None).into(),
                    files,
                    view: None,
                }
            }),
        }
    }

    #[cfg(test)]
    fn build(&self, observation: Observation) -> Result<File, ContextError> {
        self.build_with(observation, Trace::default())
    }

    /// Consolidates one observation without inferring missing evidence or choosing an action.
    fn build_with(&self, observation: Observation, trace: Trace<'_>) -> Result<File, ContextError> {
        let mut file = self.build_item(observation, trace)?;
        self.enrich(&mut file, trace)?;
        Ok(file)
    }

    /// Builds one item from its observation and an Inventory query for its keys.
    fn build_item(&self, observation: Observation, trace: Trace<'_>) -> Result<File, ContextError> {
        let (remote_id, lookup_local_identity, path) = match &observation {
            Observation::Capture(_) => return Err(ContextError::InvalidCapture),
            Observation::Local { data, .. } => (None, data.identity.clone(), data.path.clone()),
            Observation::Remote(data) => (data.remote_id.clone(), Evidence::NotCollected, None),
        };
        let sync_root_id = self.config.sync_root_id.clone();
        let lookup = match (&remote_id, &lookup_local_identity, &path) {
            (Some(remote_id), local_identity, local_path) => Some(InventoryLookup {
                account_id: self.config.account_id.clone(),
                sync_root_id: sync_root_id.clone(),
                item_id: None,
                remote_id: Some(remote_id.clone()),
                local_identity: local_identity.clone(),
                local_path: local_path.clone(),
            }),
            (None, Evidence::Known(_), local_path) => Some(InventoryLookup {
                account_id: self.config.account_id.clone(),
                sync_root_id: sync_root_id.clone(),
                item_id: None,
                remote_id: None,
                local_identity: lookup_local_identity.clone(),
                local_path: local_path.clone(),
            }),
            (None, _, Some(local_path)) => Some(InventoryLookup {
                account_id: self.config.account_id.clone(),
                sync_root_id: sync_root_id.clone(),
                item_id: None,
                remote_id: None,
                local_identity: Evidence::NotCollected,
                local_path: Some(local_path.clone()),
            }),
            (None, _, None) => None,
        };
        let inventory_context = trace.inventory_context();
        let lookup_result = lookup
            .map(|request| {
                trace.lookup(|| {
                    self.inventory
                        .lookup_with_context(request, inventory_context.as_ref())
                })
            })
            .map(|result| (result.status, result.snapshot));
        let (lookup_status, snapshot) =
            match lookup_result.unwrap_or((InventoryLookupStatus::Error, None)) {
                (InventoryLookupStatus::Found, Some(snapshot)) => {
                    (InventoryLookupStatus::Found, Some(snapshot))
                }
                (InventoryLookupStatus::NotFound, None) => (InventoryLookupStatus::NotFound, None),
                (status, None) if status != InventoryLookupStatus::Found => (status, None),
                _ => (InventoryLookupStatus::Error, None),
            };

        let mut file = self.compose(observation, lookup_status, snapshot)?;
        if let Ok(mut cache) = trace.wait(Resource::Context, || self.cache.lock()) {
            cache.consolidate(&mut file);
        }
        Ok(file)
    }

    /// Joins an observation with the record its keys name, if they name exactly one.
    fn compose(
        &self,
        observation: Observation,
        lookup_status: InventoryLookupStatus,
        snapshot: Option<crate::inventory::models::InventorySnapshot>,
    ) -> Result<File, ContextError> {
        let (sync_root_id, local, remote, observations, remote_id, lookup_local_identity) =
            match observation {
                Observation::Capture(_) => return Err(ContextError::InvalidCapture),
                Observation::Local { source, data } => {
                    self.validate_scope(&data.sync_root_id)?;
                    validate_local_paths(&data)?;
                    let origin = match source {
                        LocalObservationSource::Scanner => ObservationOrigin::Scanner,
                        LocalObservationSource::Watcher => ObservationOrigin::Local,
                    };
                    let observations = Observations {
                        local_epoch: None,
                        remote_epoch: None,
                        remote_generation: None,
                        latest_origin: origin,
                        local_coverage: data.coverage,
                        remote_coverage: ObservationCoverage::Unavailable,
                        local_generation: None,
                        observed_at: data.observed_at,
                    };
                    let lookup_local_identity = data.identity.clone();
                    let local = local_state(data);
                    (
                        self.config.sync_root_id.clone(),
                        local,
                        unknown_remote_state(),
                        observations,
                        None,
                        lookup_local_identity,
                    )
                }
                Observation::Remote(data) => {
                    self.validate_remote_scope(&data)?;
                    let observations = Observations {
                        local_epoch: None,
                        remote_epoch: None,
                        remote_generation: None,
                        latest_origin: ObservationOrigin::Remote,
                        local_coverage: ObservationCoverage::Unavailable,
                        remote_coverage: data.coverage,
                        local_generation: None,
                        observed_at: data.observed_at,
                    };
                    let remote_id = data.remote_id.clone();
                    let remote = remote_state(data);
                    (
                        self.config.sync_root_id.clone(),
                        unknown_local_state(),
                        remote,
                        observations,
                        remote_id,
                        Evidence::NotCollected,
                    )
                }
            };

        let registered_path = snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.local_path.clone());
        let (identity, baseline, pending_operations, prior_conflict, inventory_revision) =
            match (lookup_status, snapshot) {
                (InventoryLookupStatus::Found, Some(snapshot)) => {
                    let mut identity = snapshot.identity;
                    identity.remote_id = remote_id.or(identity.remote_id);
                    (
                        identity,
                        snapshot.baseline,
                        analysis_operations(snapshot.pending_operations),
                        snapshot.prior_conflict,
                        Some(snapshot.revision),
                    )
                }
                (status, _) => (
                    FileIdentity {
                        account_id: self.config.account_id.clone(),
                        sync_root_id,
                        item_id: None,
                        remote_id,
                        local_identity: lookup_local_identity,
                    },
                    match status {
                        InventoryLookupStatus::NotFound => Baseline::never_synced(),
                        _ => Baseline::unavailable(),
                    },
                    Vec::new(),
                    None,
                    None,
                ),
            };

        let mut local = local;
        if local.path.is_none() {
            local.path = registered_path;
        }
        let registration_id = if lookup_status == InventoryLookupStatus::NotFound {
            use std::io::Read;
            let mut bytes = [0u8; 16];
            std::fs::File::open("/dev/urandom")
                .and_then(|mut source| source.read_exact(&mut bytes))
                .map_err(|_| ContextError::InventoryUnavailable)?;
            Some(crate::models::ItemId(
                bytes.iter().map(|byte| format!("{byte:02x}")).collect(),
            ))
        } else {
            None
        };
        Ok(File {
            identity,
            registration_id,
            local,
            remote,
            baseline,
            observations,
            environment: self.config.environment(),
            inventory_lookup: lookup_status,
            pending_operations,
            prior_conflict,
            initial_association_authorized: self.config.initial_association_authorized,
            inventory_revision,
            association_candidates: Vec::new(),
        })
    }

    fn validate_scope(&self, sync_root_id: &SyncRootId) -> Result<(), ContextError> {
        if sync_root_id != &self.config.sync_root_id {
            return Err(ContextError::ScopeMismatch);
        }
        Ok(())
    }

    fn validate_remote_scope(&self, observation: &RemoteObservation) -> Result<(), ContextError> {
        let scope = &observation.scope;
        self.validate_scope(&scope.sync_root_id)?;
        if scope.account_id != self.config.account_id
            || scope.provider_id != self.config.provider_id
        {
            return Err(ContextError::ScopeMismatch);
        }
        Ok(())
    }
}

fn validate_local_paths(observation: &LocalObservation) -> Result<(), ContextError> {
    if let Some(path) = &observation.path {
        validate_relative_path(path)?;
    }
    if let Evidence::Known(parent) = &observation.parent {
        validate_relative_path(parent)?;
    }
    Ok(())
}

fn validate_relative_path(path: &Path) -> Result<(), ContextError> {
    if path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(ContextError::PathOutsideRoot);
    }
    Ok(())
}

pub(crate) fn local_state(observation: LocalObservation) -> LocalState {
    LocalState {
        representation: observation.representation,
        state: observation.state,
        path: observation.path,
        name: observation.name,
        parent: observation.parent,
        kind: observation.kind,
        identity: observation.identity,
        size: observation.size,
        modified_at: observation.modified_at,
        changed_at: observation.changed_at,
        checksum: observation.checksum,
        capabilities: observation.capabilities,
    }
}

fn remote_state(observation: RemoteObservation) -> RemoteState {
    RemoteState {
        state: observation.state,
        id: observation.remote_id,
        name: observation.name,
        parents: observation.parents,
        mime_type: observation.mime_type,
        size: observation.size,
        checksum: observation.checksum,
        version: observation.version,
        modified_time: observation.modified_time,
        trashed: observation.trashed,
        capabilities: observation.capabilities,
    }
}

fn unknown_local_state() -> LocalState {
    LocalState {
        representation: Evidence::NotCollected,
        state: FileState::Unknown,
        path: None,
        name: Evidence::NotCollected,
        parent: Evidence::NotCollected,
        kind: Evidence::NotCollected,
        identity: Evidence::NotCollected,
        size: Evidence::NotCollected,
        modified_at: Evidence::NotCollected,
        changed_at: Evidence::NotCollected,
        checksum: Evidence::NotCollected,
        capabilities: Evidence::NotCollected,
    }
}

fn unknown_remote_state() -> RemoteState {
    RemoteState {
        state: FileState::Unknown,
        id: None,
        name: Evidence::NotCollected,
        parents: Evidence::NotCollected,
        mime_type: Evidence::NotCollected,
        size: Evidence::NotCollected,
        checksum: Evidence::NotCollected,
        version: Evidence::NotCollected,
        modified_time: Evidence::NotCollected,
        trashed: Evidence::NotCollected,
        capabilities: Evidence::NotCollected,
    }
}

/// Failure to construct a File from an observation and its configured synchronization scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContextError {
    /// A required root or configured identity is empty or malformed.
    InvalidConfiguration,
    /// A capture is malformed, out of order or cannot be represented safely.
    InvalidCapture,
    /// The configured Inventory could not be opened.
    InventoryUnavailable,
    /// Observation account, provider, or sync root differs from this Context.
    ScopeMismatch,
    /// An observed local path is absolute or escapes the configured root.
    PathOutsideRoot,
}

impl std::fmt::Display for ContextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Context could not build a File: {self:?}")
    }
}

impl std::error::Error for ContextError {}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod capture_tests;
#[cfg(test)]
mod region_tests;

impl Context {
    pub(super) fn set_on_demand(&self, enabled: bool) {
        let _round = self.rounds.lock().unwrap();
        self.on_demand
            .store(enabled, std::sync::atomic::Ordering::Release);
        self.captures.lock().unwrap().forget();
        *self.cache.lock().unwrap() = cache::Cache::default();
        self.horizon
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    /// A request changes only the requested item's `environment.materialize`, so the
    /// retained view is updated for that item instead of being discarded for the scope.
    pub(super) fn request_materialization(&self, item: crate::models::ItemId) {
        let _round = self.rounds.lock().unwrap();
        self.materializations.lock().unwrap().insert(item.clone());
        self.retain_request(&item, true);
    }
    /// Forgets a request, so the item stays available on demand.
    pub(super) fn withdraw_materialization(&self, item: &crate::models::ItemId) {
        let _round = self.rounds.lock().unwrap();
        self.materializations.lock().unwrap().remove(item);
        self.give_up_failed_materialization(item);
        self.retain_request(item, false);
    }
    /// A failed attempt still stands for the request in later rounds and after a restart,
    /// until its record says that the user gave it up.
    fn give_up_failed_materialization(&self, item: &crate::models::ItemId) {
        use crate::inventory::models::{
            InventoryLookup, InventoryWrite, OperationState, PersistedEffect, RecoveryIssue,
        };
        let lookup = self.inventory.lookup(InventoryLookup {
            account_id: self.config.account_id.clone(),
            sync_root_id: self.config.sync_root_id.clone(),
            item_id: Some(item.clone()),
            remote_id: None,
            local_identity: Evidence::NotCollected,
            local_path: None,
        });
        let Some(snapshot) = lookup.snapshot else {
            return;
        };
        let Some(attempt) = snapshot
            .pending_operations
            .iter()
            .rev()
            .find(|op| op.action == crate::models::OperationAction::Materialize)
            .filter(|op| op.state == OperationState::Failed)
        else {
            return;
        };
        self.inventory.write(InventoryWrite {
            operation_id: attempt.id.clone(),
            item_id: item.clone(),
            identity: snapshot.identity.clone(),
            expected_revision: Some(snapshot.revision),
            effect: PersistedEffect::RecoveryObserved {
                outcome: crate::models::ExecutionEffect::NotApplied,
                issue: Some(RecoveryIssue::Cancelled),
                effect: None,
            },
            recorded_at: crate::orchestrator::timestamp(),
        });
    }
    fn retain_request(&self, item: &crate::models::ItemId, requested: bool) {
        if let Some((_, files)) = self.captures.lock().unwrap().consolidated.as_mut() {
            for file in files
                .iter_mut()
                .filter(|file| file.identity.item_id.as_ref() == Some(item))
            {
                std::sync::Arc::make_mut(file).environment.materialize = requested;
            }
        }
        self.horizon
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    /// Overwrite one item's capture facts in the retained view, as a round taken
    /// before the latest Inventory writes would have left them.
    #[cfg(test)]
    pub(super) fn retain_capture(&self, item: &crate::models::ItemId, update: impl Fn(&mut File)) {
        let _round = self.rounds.lock().unwrap();
        if let Some((_, files)) = self.captures.lock().unwrap().consolidated.as_mut() {
            files
                .iter_mut()
                .filter(|file| file.identity.item_id.as_ref() == Some(item))
                .for_each(|file| update(std::sync::Arc::make_mut(file)));
        }
    }
    /// Drop the retained view so the next round assembles it again from current evidence.
    /// Rounds with unchanged evidence reuse the retained view as is, so a value written by
    /// `retain_capture` after the last assembly would otherwise outlive the scenario.
    #[cfg(test)]
    pub(super) fn discard_retained_capture(&self) {
        let _round = self.rounds.lock().unwrap();
        self.captures.lock().unwrap().forget();
    }
    #[cfg(test)]
    pub(super) fn holds_view(&self) -> bool {
        self.captures.lock().unwrap().consolidated.is_some()
    }
    pub(super) fn on_demand(&self) -> bool {
        self.on_demand.load(std::sync::atomic::Ordering::Acquire)
    }
    /// Lets files that already have the place of a remote item stand for it on demand as well,
    /// instead of only blocking its reference.
    pub(super) fn pair_present_files(&self) {
        self.pairing
            .store(true, std::sync::atomic::Ordering::Release);
    }
    fn pairs_present_files(&self) -> bool {
        self.on_demand() && self.pairing.load(std::sync::atomic::Ordering::Acquire)
    }
    fn present_files_paired(&self) {
        self.pairing
            .store(false, std::sync::atomic::Ordering::Release);
    }
    /// Whether pairing local files with remote items needs every record of the scope.
    fn needs_whole_scope(&self) -> bool {
        self.config.former.is_some() || self.pairs_present_files()
    }
}

impl Context {
    pub(super) fn remote_checkpoint(&self) -> Result<Option<String>, ContextError> {
        self.inventory
            .remote_checkpoint(&self.config.sync_root_id, &self.config.remote_root_id)
            .map_err(|_| ContextError::InventoryUnavailable)
    }

    pub(super) fn store_remote_checkpoint(&self, payload: &str) -> Result<(), ContextError> {
        self.inventory
            .store_remote_checkpoint(
                &self.config.sync_root_id,
                &self.config.remote_root_id,
                payload,
            )
            .map_err(|_| ContextError::InventoryUnavailable)
    }

    /// Whether an on-demand round must observe this item's content: a requested
    /// materialization, a native projection, or a materialization still in progress.
    fn content_required(
        snapshot: &crate::inventory::models::InventorySnapshot,
        requested: &std::collections::BTreeSet<crate::models::ItemId>,
    ) -> bool {
        use crate::inventory::models::{OperationState, ProjectionKind};
        snapshot
            .identity
            .item_id
            .as_ref()
            .is_some_and(|id| requested.contains(id))
            || snapshot.baseline.projection == Some(ProjectionKind::Native)
            || snapshot.pending_operations.iter().any(|op| {
                op.action == crate::models::OperationAction::Materialize
                    && matches!(
                        op.state,
                        OperationState::Pending
                            | OperationState::Running
                            | OperationState::AppliedUnconfirmed
                            | OperationState::Failed
                    )
            })
    }
}

/// Persisted operations as carried by an assembled File. A Confirmed operation keeps its
/// identity, action, state and timestamps, which decide later analysis (an unconfirmed
/// materialization, an idempotency key). Its recovery record and applied effect describe
/// a dispatch that already finished: recovery reads them from the Inventory, never from a
/// File, and they made up most of each retained File. Other states keep every field.
pub(super) fn analysis_operations(
    mut operations: Vec<crate::inventory::models::PendingOperation>,
) -> Vec<crate::inventory::models::PendingOperation> {
    for operation in &mut operations {
        if operation.state == crate::inventory::models::OperationState::Confirmed {
            operation.recovery = None;
            operation.applied_effect = None;
            operation.recovery_diagnostic = None;
        }
    }
    operations
}
