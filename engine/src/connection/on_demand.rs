//! Public demand admission uses current scoped observations and the same account worker.
use super::*;
use crate::{
    detectors::ItemSelector,
    models::{Evidence, FileState, ItemId, Path},
    placeholder::LocalRepresentation,
    synchronization::*,
};

/// How long a failed attempt may stay without the worker's verdict on trying again.
const VERDICT: std::time::Duration = std::time::Duration::from_secs(10);

impl Engine {
    /// Change retrieval policy without restarting the worker or evicting local content.
    /// Applications persist this choice with their existing synchronization configuration.
    pub async fn set_on_demand(&self, account_id: AccountId, enabled: bool) -> EngineResult<()> {
        let inner = self.inner.clone();
        self.runtime()
            .spawn(async move {
                let session = inner
                    .session(&account_id)
                    .await
                    .filter(|s| !s.orchestrator.stopping())
                    .ok_or_else(|| {
                        super::synchronization::error(SynchronizationErrorKind::NotStarted)
                    })?;
                session.detectors.set_on_demand(enabled);
                session.orchestrator.set_on_demand(enabled);
                Ok(())
            })
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
    }

    /// Materialize one associated logical item and return its confirmed absolute content path.
    /// An attempt that will be repeated by itself, as after a lost connection, is not a failure:
    /// the caller keeps waiting until the content arrives or the request is given up.
    /// Concurrent calls coalesce through the account worker. A caller that stops waiting does not
    /// cancel an admitted durable operation; `cancel_materialization` does. Descriptors never establish an association by themselves.
    pub async fn materialize(&self, account_id: AccountId, item_id: ItemId) -> EngineResult<Path> {
        let inner = self.inner.clone();
        self.runtime()
            .spawn(async move {
                let (detectors, worker) = {
                    let session = inner
                        .session(&account_id)
                        .await
                        .filter(|s| !s.orchestrator.stopping())
                        .ok_or_else(|| {
                            super::synchronization::error(SynchronizationErrorKind::NotStarted)
                        })?;
                    (session.detectors.clone(), session.orchestrator.clone())
                };
                drop(inner);
                let mut updates = worker.subscribe();
                let mut admitted = false;
                let mut refreshed = false;
                let mut demand = None;
                let mut undecided = None;
                let requested_at = crate::orchestrator::timestamp();
                loop {
                    if worker.stopping() {
                        return Err(super::synchronization::error(
                            SynchronizationErrorKind::Stopped,
                        ));
                    }
                    // Waiting on one demand reads that item only; its cost does not
                    // depend on how many other items the account holds.
                    let scoped = detectors.clone();
                    let selector = ItemSelector::Item(item_id.clone());
                    let file = tokio::task::spawn_blocking(move || scoped.current_item(&selector))
                        .await
                        .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
                        .map_err(|_| {
                            super::synchronization::error(
                                SynchronizationErrorKind::InventoryUnavailable,
                            )
                        })?
                        .ok_or_else(|| {
                            super::synchronization::error(
                                SynchronizationErrorKind::InvalidObservation,
                            )
                        })?;
                    let file = &file;
                    if file.local.state == FileState::Present
                        && file.local.representation
                            == Evidence::Known(LocalRepresentation::Content)
                        && file.baseline.projection
                            == Some(crate::inventory::models::ProjectionKind::Native)
                        && file.baseline.local.as_ref().is_some_and(|old| {
                            old.identity == file.local.identity && old.path == file.local.path
                        })
                    {
                        return Ok(worker.config().roots.local_root.join(
                            file.local.path.as_ref().ok_or_else(|| {
                                super::synchronization::error(
                                    SynchronizationErrorKind::InvalidObservation,
                                )
                            })?,
                        ));
                    }
                    // Publication of a materialization target precedes its SQLite
                    // confirmation. While its durable intent is active, destination
                    // occupancy is an execution outcome to await, not a new refusal.
                    let publishing = file.pending_operations.iter().any(|op|
                        op.action == crate::models::OperationAction::Materialize
                            && (matches!(op.state, crate::inventory::models::OperationState::Pending
                                | crate::inventory::models::OperationState::Running)
                                || (op.state == crate::inventory::models::OperationState::AppliedUnconfirmed
                                    && op.applied_effect.as_ref().is_some_and(|effect| effect.verified))));
                    // Capture facts come from the last round while persisted facts are read
                    // now. A materialization confirmed after this request can therefore meet
                    // a projection issue derived from the pre-confirmation baseline, such as
                    // its own published target. That view is stale: await the next round.
                    let confirmed = file.pending_operations.iter().any(|op| {
                        op.action == crate::models::OperationAction::Materialize
                            && op.state == crate::inventory::models::OperationState::Confirmed
                            && op.updated_at.unix_millis >= requested_at.unix_millis
                    });
                    if confirmed && file.environment.projection_issue.is_some() && !refreshed {
                        worker.request_refresh();
                        refreshed = true;
                    }
                    let publishing = publishing || confirmed;
                    // Nothing opens what was deleted meanwhile, and its deletion may wait for an
                    // answer for as long as the person takes.
                    if admitted && !publishing && file.local.state == FileState::Absent {
                        let detectors = detectors.clone();
                        tokio::task::spawn_blocking(move || {
                            detectors.withdraw_materialization(&item_id)
                        })
                        .await
                        .map_err(|_| EngineError::new(EngineErrorKind::Internal))?;
                        return Err(super::synchronization::error(
                            SynchronizationErrorKind::MaterializationCancelled,
                        ));
                    }
                    // A cancellation that arrives after the local effect loses to it.
                    if !publishing && demand.as_ref().is_some_and(crate::orchestrator::Demand::cancelled) {
                        return Err(super::synchronization::error(
                            SynchronizationErrorKind::MaterializationCancelled,
                        ));
                    }
                    if (file.environment.projection_issue.is_some() && !publishing) || matches!(&file.remote.capabilities, Evidence::Known(c) if c.can_download == Evidence::Known(false)) {
                        return Err(super::synchronization::error(SynchronizationErrorKind::MaterializationFailed));
                    }
                    if !admitted && (file.baseline.projection == Some(crate::inventory::models::ProjectionKind::Native)
                        || file.pending_operations.iter().any(|op| op.action == crate::models::OperationAction::Materialize && matches!(op.state, crate::inventory::models::OperationState::Pending | crate::inventory::models::OperationState::Running | crate::inventory::models::OperationState::AppliedUnconfirmed))) {
                        demand = Some(worker.demand(item_id.clone()));
                        worker.request_refresh();
                        admitted = true;
                    }
                    if !admitted {
                        let expected = crate::placeholder::for_item(
                            &file.identity,
                            &worker.config().provider_id,
                        )
                        .ok_or_else(|| {
                            super::synchronization::error(
                                SynchronizationErrorKind::InvalidObservation,
                            )
                        })?;
                        if !matches!(&file.local.representation,
                            Evidence::Known(LocalRepresentation::Placeholder(descriptor))
                            if crate::placeholder::describes(descriptor, &expected, Some(&file.baseline)))
                            || file.baseline.projection
                                != Some(
                                    crate::inventory::models::ProjectionKind::RemoteOnlyShortcut,
                                )
                        {
                            return Err(super::synchronization::error(
                                SynchronizationErrorKind::InvalidObservation,
                            ));
                        }
                        demand = Some(worker.demand(item_id.clone()));
                        detectors.request_materialization(item_id.clone());
                        worker.request_refresh();
                        admitted = true;
                    }
                    // Only the latest attempt tells how the request stands: a connection
                    // lost midway is followed by another attempt, without a new request.
                    let attempt = file
                        .pending_operations
                        .iter()
                        .filter(|op| op.action == crate::models::OperationAction::Materialize
                            && op.updated_at.unix_millis >= requested_at.unix_millis)
                        .max_by_key(|op| op.updated_at.unix_millis);
                    if attempt.is_some_and(|op| op.state == crate::inventory::models::OperationState::AppliedUnconfirmed
                        && !op.applied_effect.as_ref().is_some_and(|effect| effect.verified))
                    {
                        return Err(super::synchronization::error(SynchronizationErrorKind::MaterializationFailed));
                    }
                    let failed = attempt.is_some_and(|op| op.state == crate::inventory::models::OperationState::Failed
                        && !op.recovery_diagnostic.as_ref().is_some_and(|proof|
                            proof.outcome == crate::models::ExecutionEffect::NotApplied
                                && proof.issue == Some(crate::inventory::models::RecoveryIssue::SourceChanged)));
                    let blocker = worker.item_pending(&item_id);
                    if blocker.as_ref().is_some_and(|p| {
                        p.since.unix_millis >= requested_at.unix_millis && matches!(
                            p.issue.kind,
                            SynchronizationIssueKind::Conflict
                                | SynchronizationIssueKind::Unsupported(_)
                                | SynchronizationIssueKind::OperationFailed
                                | SynchronizationIssueKind::RecoveryRequired
                        ) && !p.issue.retryable
                    }) {
                        return Err(super::synchronization::error(
                            SynchronizationErrorKind::MaterializationFailed,
                        ));
                    }
                    // The journal records a failure before the worker states whether it tries
                    // again, and an attempt can end between both reads.
                    if failed && blocker.is_none() {
                        let since = *undecided.get_or_insert_with(std::time::Instant::now);
                        if since.elapsed() >= VERDICT {
                            return Err(super::synchronization::error(
                                SynchronizationErrorKind::MaterializationFailed,
                            ));
                        }
                    } else {
                        undecided = None;
                    }
                    tokio::select! {
                        _ = updates.changed() => {},
                        _ = tokio::time::sleep(std::time::Duration::from_millis(200)) => {},
                    }
                }
            })
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
    }

    /// Give up a requested download that is running or waiting for its next attempt, leaving the item available on
    /// demand. Its callers receive `MaterializationCancelled`. Returns false when no such
    /// download is running: automatic synchronization cannot be cancelled per file. A download
    /// whose content is already being published finishes normally.
    pub async fn cancel_materialization(
        &self,
        account_id: AccountId,
        item_id: ItemId,
    ) -> EngineResult<bool> {
        let inner = self.inner.clone();
        self.runtime()
            .spawn(async move {
                let (detectors, worker) = {
                    let sessions = inner.synchronizations.lock().await;
                    let session = sessions
                        .get(&account_id)
                        .filter(|s| !s.orchestrator.stopping())
                        .ok_or_else(|| {
                            super::synchronization::error(SynchronizationErrorKind::NotStarted)
                        })?;
                    (session.detectors.clone(), session.orchestrator.clone())
                };
                let waiting = worker.item_pending(&item_id).is_some_and(|p| {
                    p.issue.kind == SynchronizationIssueKind::OperationFailed && p.issue.retryable
                });
                if !waiting && !worker.observations.cancellable(&item_id) {
                    return Ok(false);
                }
                // The request goes first, so the stopped download is not planned again.
                let item = item_id.clone();
                tokio::task::spawn_blocking(move || detectors.withdraw_materialization(&item))
                    .await
                    .map_err(|_| EngineError::new(EngineErrorKind::Internal))?;
                worker.cancel_demand(&item_id);
                worker.observations.cancel(&item_id);
                if waiting {
                    // Nothing runs that would ask for the evidence that ends the wait.
                    worker.request_refresh();
                }
                Ok(true)
            })
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
    }
}

impl Engine {
    /// Resolve a desktop activation within an active root using Inventory association and
    /// observed descriptor bytes. The filename and a caller-supplied descriptor grant no authority.
    pub async fn materialize_path(&self, path: Path) -> EngineResult<Path> {
        use std::path::Component;
        if !path.is_absolute()
            || path
                .components()
                .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
        {
            return Err(super::synchronization::error(
                SynchronizationErrorKind::InvalidConfiguration,
            ));
        }
        let (account, relative, session) =
            self.inner.session_at(&path).await.ok_or_else(|| {
                super::synchronization::error(SynchronizationErrorKind::NotStarted)
            })?;
        let (detectors, worker) = (session.detectors.clone(), session.orchestrator.clone());
        drop(session);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let mut updates = worker.subscribe();
        let mut refreshed = false;
        loop {
            let scoped = detectors.clone();
            let selector = ItemSelector::Path(relative.clone());
            let file = self
                .runtime()
                .spawn_blocking(move || scoped.current_item(&selector))
                .await
                .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
                .map_err(|_| {
                    super::synchronization::error(SynchronizationErrorKind::InventoryUnavailable)
                })?;
            if let Some(file) = &file {
                if let Some(item) = &file.identity.item_id {
                    if matches!(
                        file.baseline.projection,
                        Some(
                            crate::inventory::models::ProjectionKind::RemoteOnlyShortcut
                                | crate::inventory::models::ProjectionKind::Native
                        )
                    ) && matches!(
                        file.local.representation,
                        Evidence::Known(
                            LocalRepresentation::Placeholder(_) | LocalRepresentation::Content
                        )
                    ) {
                        return self.materialize(account, item.clone()).await;
                    }
                }
                if file.observations.local_coverage
                    == crate::detectors::ObservationCoverage::Complete
                    && file.observations.remote_coverage
                        == crate::detectors::ObservationCoverage::Complete
                {
                    return Err(super::synchronization::error(
                        SynchronizationErrorKind::InvalidObservation,
                    ));
                }
            }
            // Fresh evidence is requested only when the current view cannot resolve the path,
            // such as a cold activation before the first rounds after a restart.
            if !refreshed {
                worker.request_refresh();
                refreshed = true;
            }
            if worker.stopping() || std::time::Instant::now() >= deadline {
                return Err(super::synchronization::error(
                    SynchronizationErrorKind::MaterializationFailed,
                ));
            }
            let _ = updates.current();
            // Public subscriptions can be awaited from any application executor.
            let wait = self.runtime().spawn(async {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            });
            wait.await
                .map_err(|_| EngineError::new(EngineErrorKind::Internal))?;
        }
    }
}
