//! Item views consume existing observations; they never request collection or execute work.
use super::*;
use crate::{
    models::Path,
    sync_view::{project_items, ItemCatalog},
    EngineError, EngineErrorKind, EngineResult, SynchronizationErrorKind,
};
use std::collections::BTreeSet;
impl Engine {
    /// Returns all known items in a started account scope, including deferred and remote-only
    /// items. None means no session. A stopped session retains facts but makes no fresh sync claim.
    /// No provider request or filesystem scan is initiated by this read-only query.
    pub async fn item_synchronization_states(
        &self,
        account_id: AccountId,
    ) -> EngineResult<Option<ItemCatalog>> {
        self.item_states(account_id, None).await
    }

    /// The items at `paths`, relative to the account's folder, with the same states as
    /// [`Self::item_synchronization_states`]. Paths without a known item are left out, and
    /// `subtree_state` is absent because it needs every descendant. Meant for a reader that
    /// follows a few files: the scope's full item list is neither built nor kept for it.
    pub async fn path_synchronization_states(
        &self,
        account_id: AccountId,
        paths: BTreeSet<Path>,
    ) -> EngineResult<Option<ItemCatalog>> {
        self.item_states(account_id, Some(paths)).await
    }

    async fn item_states(
        &self,
        account_id: AccountId,
        paths: Option<BTreeSet<Path>>,
    ) -> EngineResult<Option<ItemCatalog>> {
        let inner = self.inner.clone();
        self.runtime()
            .spawn(async move {
                let (detectors, worker) = {
                    let sessions = inner.synchronizations.lock().await;
                    let Some(session) = sessions.get(&account_id) else {
                        return Ok(None);
                    };
                    (session.detectors.clone(), session.orchestrator.clone())
                };
                let whole = paths.is_none();
                let (capture_revision, mut stable, files) =
                    tokio::task::spawn_blocking(move || match &paths {
                        Some(paths) => detectors.current_paths(paths),
                        None => detectors.current_files(),
                    })
                    .await
                    .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
                    .map_err(|_| {
                        EngineError::new(EngineErrorKind::Synchronization(
                            SynchronizationErrorKind::InventoryUnavailable,
                        ))
                    })?;
                // The Files are shared with the retained view: settle the remote epoch
                // on the projection's input, never on the shared File.
                let files = files
                    .iter()
                    .map(|file| (file.as_ref(), worker.settled_remote_epoch(file)))
                    .collect::<Vec<_>>();
                let root = worker.snapshot();
                let epoch = worker.collection_epoch();
                let active = !worker.stopping();
                stable &= capture_revision == worker.coordinator.capture_revision();
                let changed = files
                    .iter()
                    .filter(|(file, _)| !worker.observations.guard(file).current())
                    .map(|(file, _)| file.identity.clone())
                    .collect::<Vec<_>>();
                let mut items =
                    project_items(files, &worker.coordinator.pending(), active, epoch, stable);
                for item in &mut items {
                    if changed.contains(&item.identity)
                        && item.state == crate::sync_view::ItemState::Synchronized
                    {
                        item.state = crate::sync_view::ItemState::Unverified;
                        item.reason = Some(crate::sync_view::ItemReason::Observation);
                    }
                }
                if worker
                    .coordinator
                    .initial_remote
                    .load(std::sync::atomic::Ordering::Acquire)
                {
                    for item in &mut items {
                        if item.identity.remote_id.is_none()
                            && item.state == crate::sync_view::ItemState::Waiting
                        {
                            item.reason =
                                Some(crate::sync_view::ItemReason::InitialSynchronization);
                        }
                    }
                }
                if let Some(plan) = root.work.plan.as_ref().filter(|_| active) {
                    for item in &mut items {
                        if crate::orchestrator::same_item(&plan.item, &item.item)
                            && !matches!(
                                item.state,
                                crate::sync_view::ItemState::Conflict
                                    | crate::sync_view::ItemState::Attention
                            )
                        {
                            item.state = crate::sync_view::ItemState::Synchronizing;
                            item.reason = Some(crate::sync_view::ItemReason::Work);
                        }
                    }
                }
                if whole {
                    crate::sync_view::aggregate_folders(&mut items);
                } else {
                    for item in &mut items {
                        item.subtree_state = None;
                    }
                }
                Ok(Some(ItemCatalog {
                    account: account_id,
                    root: root.scope.root.clone(),
                    session: root.session,
                    capture_revision,
                    observed: std::time::Instant::now(),
                    stable,
                    items,
                }))
            })
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
    }
}
