//! Account manager: the only path between the application and the synchronizations of an account.
//!
//! An account is a list of synchronized folders. Each entry is one independent connection, with
//! its own session, Inventory, observers and worker, which live in the sibling modules and know
//! nothing about the list. The manager creates and removes those connections, forwards commands,
//! joins their state into one account and keeps the shared sign-in until the last one has
//! drained. It never reads, compares or transfers files.
mod join;
mod moves;
mod selected;

use super::{synchronization::SynchronizationMonitor, *};
use crate::{
    conflicts::{ConflictError, ConflictResolutionStatus, ConflictSummary, ResolveConflictRequest},
    models::{Id, ItemId, Path},
    sync_view::{AccountView, ItemCatalog, ViewSubscription},
    synchronization::*,
    DeletionRequest,
};
pub(super) use join::account_view;
use selected::Selected;
use std::collections::BTreeSet;

/// The synchronizations as single connections. Every method acts on exactly one; the public
/// methods of [`Engine`] with the same name document the contracts.
#[derive(Clone)]
pub(super) struct Connections {
    pub(super) inner: Arc<Inner>,
}

impl Connections {
    pub(super) fn runtime(&self) -> &Runtime {
        self.inner.runtime()
    }
}

/// The accounts of selected folders. Every other account has a single folder.
#[derive(Default)]
pub(super) struct Manager(Mutex<HashMap<AccountId, Arc<Selected>>>);

impl Manager {
    /// The selected folders of the account that `connection` belongs to.
    pub(super) fn selected(&self, connection: &AccountId) -> Option<Arc<Selected>> {
        self.0.lock().unwrap().get(&connection.owner()).cloned()
    }
}

/// The synchronized folders of one account.
enum Folders {
    /// Holds exactly one folder, whose connection keeps the identity of the account. So
    /// everything recorded for the account, such as its sign-in, Inventory, change cursor and
    /// references, belongs to that folder.
    Single(AccountId),
    /// Holds any number of folders, each with a connection of its own.
    Selected(Arc<Selected>),
}

fn invalid() -> EngineError {
    super::synchronization::error(SynchronizationErrorKind::InvalidConfiguration)
}

fn not_started() -> EngineError {
    super::synchronization::error(SynchronizationErrorKind::NotStarted)
}

impl Engine {
    pub(super) fn connections(&self) -> Connections {
        Connections {
            inner: self.inner.clone(),
        }
    }

    fn folders(&self, account: &AccountId) -> Folders {
        match self.inner.manager.selected(account) {
            Some(selected) => Folders::Selected(selected),
            None => Folders::Single(account.clone()),
        }
    }

    /// The connection of the only folder of the account. An account of selected folders has to
    /// be disconnected before it can hold a single one.
    fn single(&self, account: &AccountId) -> EngineResult<AccountId> {
        match self.folders(account) {
            Folders::Single(connection) if !connection.is_folder() => Ok(connection),
            _ => Err(invalid()),
        }
    }

    /// Stops one selected folder and forgets it. Its files stay on both sides.
    pub(super) async fn release(&self, connection: &AccountId) {
        let inner = self.inner.clone();
        let connection = connection.clone();
        let _ = self
            .runtime()
            .spawn(async move { close(&inner, &[connection], || async { Ok(()) }).await })
            .await;
    }

    /// Selects the cloud folders of an account, each with a local folder of its own. Folders that were already selected go on without a restart, unless the
    /// preferences changed, and the ones that are missing from the request stop. Removing a
    /// folder deletes nothing. A folder that cannot start is reported and does not hold back
    /// the others.
    ///
    /// An account that synchronizes a single folder has to be disconnected first.
    pub async fn configure_selected_folders(
        &self,
        request: SelectedFoldersRequest,
        preferences: SynchronizationPreferences,
    ) -> EngineResult<SelectedFoldersResult> {
        selected::validate(&request)?;
        let account = self
            .inner
            .accounts
            .get(GetAccountRequest {
                account_id: request.account_id.clone(),
            })?
            .account
            .id;
        let engine = self.clone();
        self.runtime()
            .spawn(async move {
                if engine
                    .inner
                    .synchronizations
                    .lock()
                    .await
                    .contains_key(&account)
                {
                    return Err(invalid());
                }
                let selected = engine
                    .inner
                    .manager
                    .0
                    .lock()
                    .unwrap()
                    .entry(account.clone())
                    .or_insert_with(|| Selected::new(account.clone(), &engine.inner))
                    .clone();
                selected.review_moves();
                Ok(selected.configure(&engine, request, preferences).await)
            })
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
    }

    /// The selected folders of the account one by one; `None` for an account with a single
    /// folder. Changes are announced by the view of the account.
    pub fn selected_folders(&self, account_id: &AccountId) -> Option<SelectedFoldersView> {
        let selected = self.inner.manager.selected(account_id)?;
        Some(SelectedFoldersView {
            local_root: selected.root(),
            folders: selected
                .folders()
                .into_iter()
                .filter_map(|folder| {
                    Some(SelectedFolderView {
                        state: self.inner.views.part(&folder.connection)?.state.clone(),
                        id: folder.choice,
                        name: folder.name,
                        local_root: folder.local_root,
                        remote_root_id: folder.remote_root,
                    })
                })
                .collect(),
            moves: selected.moves.told(),
        })
    }

    /// Name and latest view of each selected folder of the account, or `None` for an account
    /// with a single folder.
    pub fn selected_folder_views(
        &self,
        account_id: &AccountId,
    ) -> Option<Vec<(String, Arc<AccountView>)>> {
        let selected = self.inner.manager.selected(account_id)?;
        Some(
            selected
                .folders()
                .into_iter()
                .filter_map(|folder| {
                    Some((folder.name, self.inner.views.part(&folder.connection)?))
                })
                .collect(),
        )
    }

    /// Starts one bounded coordination worker for an explicitly configured account.
    /// Identical running configuration is idempotent; changing an active scope requires stopping it.
    /// Read-only producers start immediately; mutations still require an executable Analyzer plan.
    pub async fn start_synchronization(
        &self,
        mut request: StartSynchronizationRequest,
    ) -> EngineResult<SynchronizationStatus> {
        request.account_id = self.single(&request.account_id)?;
        self.connections().start_synchronization(request).await
    }

    /// Applies saved roots independently of observers. A scope change drains the old worker
    /// before the new scope can admit operations. Configuring the scope enables recoverable
    /// trash propagation with explicit deletion review for confirmed replicas, including after restoration.
    pub async fn configure_synchronization(
        &self,
        mut request: StartSynchronizationRequest,
    ) -> EngineResult<SynchronizationStatus> {
        request.account_id = self.single(&request.account_id)?;
        self.connections().configure_synchronization(request).await
    }

    /// Observes one account without configuring or starting a worker.
    pub fn monitor_synchronization(&self, account_id: AccountId) -> SynchronizationMonitor {
        self.connections().monitor_synchronization(account_id)
    }

    /// Starts an exact scope with explicit permission to associate equivalent preexisting replicas.
    /// Permission lasts only for this worker session.
    pub async fn start_synchronization_with_initial_association(
        &self,
        mut request: StartSynchronizationRequest,
    ) -> EngineResult<SynchronizationStatus> {
        request.account_id = self.single(&request.account_id)?;
        self.connections()
            .start_synchronization_with_initial_association(request)
            .await
    }

    /// Explicitly enables recoverable trash propagation for this worker session only.
    /// Low-level startup and initial-association startup leave this policy disabled.
    pub async fn start_synchronization_with_trash_propagation(
        &self,
        mut request: StartSynchronizationRequest,
    ) -> EngineResult<SynchronizationStatus> {
        request.account_id = self.single(&request.account_id)?;
        self.connections()
            .start_synchronization_with_trash_propagation(request)
            .await
    }

    /// Configures one account with explicit direction and recoverable deletion policy.
    ///
    /// Choosing the two folders of an account also associates the replicas that already match in
    /// them: the same folder, or a file with the same content, at the same place. Nothing is
    /// transferred or replaced; different content remains a conflict.
    pub async fn configure_synchronization_with_preferences(
        &self,
        mut request: StartSynchronizationRequest,
        preferences: SynchronizationPreferences,
    ) -> EngineResult<SynchronizationStatus> {
        request.account_id = self.single(&request.account_id)?;
        self.connections()
            .configure_synchronization_with_preferences(request, preferences)
            .await
    }

    /// Stops admission and waits for the current operation's real receipt and worker termination.
    /// An uncertain operation is left in Inventory for recovery and is never automatically replayed.
    pub async fn stop_synchronization(
        &self,
        account_id: AccountId,
    ) -> EngineResult<SynchronizationStatus> {
        match self.folders(&account_id) {
            Folders::Single(connection) => {
                self.connections().stop_synchronization(connection).await
            }
            Folders::Selected(selected) => {
                let _transition = selected.transition.lock().await;
                let mut parts = Vec::new();
                for folder in selected.folders() {
                    let connections = self.connections();
                    let status = connections.stop_synchronization(folder.connection).await?;
                    parts.push((folder.name, status));
                }
                Ok(join::status(&account_id, parts))
            }
        }
    }

    /// Attests captured replica convergence without equating an idle queue with completion.
    /// Busy/unreadable Inventory or a replaced root returns an error rather than partial proof.
    pub async fn synchronization_audit(
        &self,
        account_id: AccountId,
    ) -> EngineResult<SynchronizationAudit> {
        match self.folders(&account_id) {
            Folders::Single(connection) => {
                self.connections().synchronization_audit(connection).await
            }
            Folders::Selected(selected) => {
                let mut parts = Vec::new();
                for connection in selected.connections() {
                    parts.push(self.connections().synchronization_audit(connection).await?);
                }
                join::audits(&account_id, selected.root(), parts).ok_or_else(not_started)
            }
        }
    }

    /// Reads both replicas of the account completely, verifies them again and gives every item
    /// that failed another attempt now. Requests no effect of its own: differences follow the
    /// ordinary analysis, policy and consent.
    pub async fn retry_verification(&self, account_id: AccountId) -> EngineResult<()> {
        match self.folders(&account_id) {
            Folders::Single(connection) => self.connections().retry_verification(connection).await,
            Folders::Selected(selected) => {
                let mut result = Err(not_started());
                for connection in selected.connections() {
                    let retried = self.connections().retry_verification(connection).await;
                    result = result.or(retried);
                }
                result
            }
        }
    }

    /// Lets the user unlock the keyring that holds the account's credentials, waits for the
    /// answer and then starts [`Self::retry_verification`]. DriveSync never asks for this by
    /// itself: without it, the synchronization resumes once the keyring is unlocked elsewhere.
    pub async fn unlock_credentials(&self, account_id: AccountId) -> EngineResult<()> {
        let (accounts, account) = (self.inner.accounts.clone(), account_id.clone());
        self.inner
            .runtime()
            .spawn(async move { accounts.unlock(account).await })
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))??;
        self.retry_verification(account_id).await
    }

    /// Forgets what DriveSync recorded about an item that it cannot settle, and about everything
    /// inside a folder, and compares both copies as if they were new. No copy is changed or
    /// removed by this: equal ones are associated, different ones become a conflict and an item
    /// present on one side only is copied to the other, even if it had been deleted there.
    pub async fn compare_again(
        &self,
        account_id: AccountId,
        item: SynchronizationItem,
    ) -> EngineResult<()> {
        let (connection, item) = self.locate(account_id, item).await?;
        self.connections().compare_again(connection, item).await
    }

    /// Puts aside the notice of an item that cannot be settled now. The item stays unsynchronized
    /// and the account is not reported as synchronized because of it. The notice returns with
    /// another problem, when a solved one comes back, and with the next session. Returns `false`
    /// when the item has no notice that can be put aside, as with conflicts and deletions.
    pub async fn dismiss_problem(
        &self,
        account_id: AccountId,
        item: SynchronizationItem,
    ) -> EngineResult<bool> {
        let (connection, item) = self.locate(account_id, item).await?;
        self.connections().dismiss_problem(connection, item).await
    }

    /// Returns the newest confirmed user-visible effects for the account's configured roots.
    pub async fn recent_synchronization_activity(
        &self,
        account_id: AccountId,
        limit: usize,
    ) -> EngineResult<Vec<RecentActivity>> {
        match self.folders(&account_id) {
            Folders::Single(connection) => {
                self.connections()
                    .recent_synchronization_activity(connection, limit)
                    .await
            }
            Folders::Selected(selected) => {
                let mut recent = Vec::new();
                let mut started = false;
                for connection in selected.connections() {
                    let part = self
                        .connections()
                        .recent_synchronization_activity(connection, limit)
                        .await;
                    match part {
                        Ok(part) => {
                            started = true;
                            recent.extend(part);
                        }
                        // The other folders still have a history to show.
                        Err(error) if error == not_started() => {}
                        Err(error) => return Err(error),
                    }
                }
                if !started {
                    return Err(not_started());
                }
                recent.sort_by_key(|activity| std::cmp::Reverse(activity.confirmed_at.unix_millis));
                recent.truncate(limit);
                Ok(recent)
            }
        }
    }

    /// Latest account status without I/O, authentication, or a connectivity claim.
    pub async fn synchronization_status(
        &self,
        account_id: AccountId,
    ) -> EngineResult<SynchronizationStatus> {
        match self.folders(&account_id) {
            Folders::Single(connection) => {
                self.connections().synchronization_status(connection).await
            }
            Folders::Selected(selected) => {
                let mut parts = Vec::new();
                for folder in selected.folders() {
                    let connections = self.connections();
                    let status = connections
                        .synchronization_status(folder.connection)
                        .await?;
                    parts.push((folder.name, status));
                }
                Ok(join::status(&account_id, parts))
            }
        }
    }

    /// Subscribes to the latest state of an existing worker, usable from a GLib executor.
    pub async fn subscribe_synchronization(
        &self,
        account_id: AccountId,
    ) -> EngineResult<SynchronizationSubscription> {
        self.connections()
            .subscribe_synchronization(account_id)
            .await
    }

    /// Reads durable conflicts after the selected scope has been configured, including after restart.
    pub async fn list_conflicts(
        &self,
        account_id: AccountId,
    ) -> Result<Vec<ConflictSummary>, ConflictError> {
        match self.folders(&account_id) {
            Folders::Single(connection) => self.connections().list_conflicts(connection).await,
            Folders::Selected(selected) => {
                let mut conflicts = Vec::new();
                let mut started = false;
                for folder in selected.folders() {
                    let part = self.connections().list_conflicts(folder.connection).await;
                    match part {
                        Ok(part) => {
                            started = true;
                            conflicts.extend(part.into_iter().map(|mut conflict| {
                                conflict.local_path = conflict
                                    .local_path
                                    .map(|path| Path::from(&folder.name).join(path));
                                conflict
                            }));
                        }
                        Err(ConflictError::NotStarted) => {}
                        Err(error) => return Err(error),
                    }
                }
                started
                    .then_some(conflicts)
                    .ok_or(ConflictError::NotStarted)
            }
        }
    }

    /// Checks the exact conflict identity, including records retired by verified convergence.
    pub async fn conflict_resolution_status(
        &self,
        account_id: AccountId,
        conflict_id: Id,
    ) -> Result<ConflictResolutionStatus, ConflictError> {
        match self.folders(&account_id) {
            Folders::Single(connection) => {
                self.connections()
                    .conflict_resolution_status(connection, conflict_id)
                    .await
            }
            Folders::Selected(selected) => {
                // Only the folder of the conflict knows it; for the others it is stale.
                let mut status = Err(ConflictError::NotStarted);
                for connection in selected.connections() {
                    let part = self
                        .connections()
                        .conflict_resolution_status(connection, conflict_id.clone())
                        .await;
                    match part {
                        Ok(ConflictResolutionStatus::Stale) => {
                            status = Ok(ConflictResolutionStatus::Stale);
                        }
                        Err(ConflictError::NotStarted) => {}
                        known => return known,
                    }
                }
                status
            }
        }
    }

    /// Records one explicit choice for a reviewed revision. Actual I/O rechecks both replicas.
    pub async fn resolve_conflict(
        &self,
        mut request: ResolveConflictRequest,
    ) -> Result<(), ConflictError> {
        if let Folders::Selected(selected) = self.folders(&request.account_id) {
            let mut started = false;
            let mut found = None;
            for connection in selected.connections() {
                match self.connections().list_conflicts(connection.clone()).await {
                    Ok(conflicts) => {
                        started = true;
                        if conflicts.iter().any(|c| c.id == request.conflict_id) {
                            found = Some(connection);
                        }
                    }
                    Err(ConflictError::NotStarted) => {}
                    Err(error) => return Err(error),
                }
            }
            request.account_id = match found {
                Some(connection) => connection,
                None if started => return Err(ConflictError::NotFound),
                None => return Err(ConflictError::NotStarted),
            };
        }
        self.connections().resolve_conflict(request).await
    }

    /// Lists only unanswered, current proposals in the active account scope.
    pub async fn pending_deletions(
        &self,
        account_id: AccountId,
    ) -> EngineResult<Vec<DeletionRequest>> {
        match self.folders(&account_id) {
            Folders::Single(connection) => self.connections().pending_deletions(connection).await,
            Folders::Selected(selected) => {
                let mut requests = Vec::new();
                for (folder, part) in self.deletions(&selected).await? {
                    requests.extend(part.into_iter().map(|mut request| {
                        request.path = Path::from(&folder.name).join(request.path);
                        request
                    }));
                }
                Ok(requests)
            }
        }
    }

    /// Rejects the whole answer if any ID has expired; approval never covers later proposals.
    pub async fn answer_deletions(
        &self,
        account_id: AccountId,
        ids: Vec<String>,
        allow: bool,
    ) -> EngineResult<bool> {
        let selected = match self.folders(&account_id) {
            Folders::Single(connection) => {
                return self
                    .connections()
                    .answer_deletions(connection, ids, allow)
                    .await;
            }
            Folders::Selected(selected) => selected,
        };
        let mut left: BTreeSet<_> = ids.iter().cloned().collect();
        if left.len() != ids.len() {
            return Ok(false);
        }
        let mut answers = Vec::new();
        for (folder, part) in self.deletions(&selected).await? {
            let here: Vec<_> = part
                .into_iter()
                .map(|request| request.id)
                .filter(|id| left.remove(id))
                .collect();
            if !here.is_empty() {
                answers.push((folder.connection, here));
            }
        }
        if !left.is_empty() || answers.is_empty() {
            return Ok(false);
        }
        let mut accepted = true;
        for (connection, ids) in answers {
            accepted &= self
                .connections()
                .answer_deletions(connection, ids, allow)
                .await?;
        }
        Ok(accepted)
    }

    /// Returns all known items in a started account scope, including deferred and remote-only
    /// items. None means no session. A stopped session retains facts but makes no fresh sync claim.
    /// No provider request or filesystem scan is initiated by this read-only query.
    pub async fn item_synchronization_states(
        &self,
        account_id: AccountId,
    ) -> EngineResult<Option<ItemCatalog>> {
        match self.folders(&account_id) {
            Folders::Single(connection) => {
                self.connections()
                    .item_synchronization_states(connection)
                    .await
            }
            Folders::Selected(selected) => {
                let mut parts = Vec::new();
                for folder in selected.folders() {
                    let connections = self.connections();
                    let part = connections
                        .item_synchronization_states(folder.connection)
                        .await?;
                    parts.extend(part.map(|part| (folder.name, part)));
                }
                Ok(join::catalog(&account_id, parts))
            }
        }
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
        match self.folders(&account_id) {
            Folders::Single(connection) => {
                self.connections()
                    .path_synchronization_states(connection, paths)
                    .await
            }
            Folders::Selected(selected) => {
                let mut parts = Vec::new();
                for folder in selected.folders() {
                    let inside: BTreeSet<_> = paths
                        .iter()
                        .filter_map(|path| path.strip_prefix(&folder.name).ok())
                        .filter(|path| !path.as_os_str().is_empty())
                        .map(std::path::Path::to_owned)
                        .collect();
                    let part = self
                        .connections()
                        .path_synchronization_states(folder.connection, inside)
                        .await?;
                    parts.extend(part.map(|part| (folder.name, part)));
                }
                Ok(join::catalog(&account_id, parts))
            }
        }
    }

    /// Change retrieval policy without restarting the worker or evicting local content.
    /// Applications persist this choice with their existing synchronization configuration.
    pub async fn set_on_demand(&self, account_id: AccountId, enabled: bool) -> EngineResult<()> {
        match self.folders(&account_id) {
            Folders::Single(connection) => {
                self.connections().set_on_demand(connection, enabled).await
            }
            Folders::Selected(selected) => {
                let mut result = Err(not_started());
                for connection in selected.connections() {
                    let changed = self.connections().set_on_demand(connection, enabled).await;
                    result = result.or(changed);
                }
                result
            }
        }
    }

    /// Materialize one associated logical item and return its confirmed absolute content path.
    /// An attempt that will be repeated by itself, as after a lost connection, is not a failure:
    /// the caller keeps waiting until the content arrives or the request is given up.
    /// Concurrent calls coalesce through the account worker. A caller that stops waiting does not
    /// cancel an admitted durable operation; `cancel_materialization` does. Descriptors never establish an association by themselves.
    pub async fn materialize(&self, account_id: AccountId, item_id: ItemId) -> EngineResult<Path> {
        let connection = self.holder(account_id, &item_id).await?;
        self.connections().materialize(connection, item_id).await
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
        let connection = self.holder(account_id, &item_id).await?;
        self.connections()
            .cancel_materialization(connection, item_id)
            .await
    }

    /// Latest initialization failure, or the reason the remote folder is being read again
    /// (see [`crate::REMOTE_READ_FAILURE`]), verifications that stopped (see
    /// [`crate::VERIFICATION_UNFINISHED`]) and bounded execution failures from the current
    /// session. Initialization details clear only after successful admission or removal.
    pub fn synchronization_failure_details(
        &self,
        id: &AccountId,
    ) -> Vec<SynchronizationFailureDetail> {
        match self.folders(id) {
            Folders::Single(connection) => self
                .connections()
                .synchronization_failure_details(&connection),
            Folders::Selected(selected) => selected
                .folders()
                .into_iter()
                .flat_map(|folder| {
                    self.connections()
                        .synchronization_failure_details(&folder.connection)
                        .into_iter()
                        .map(move |mut detail| {
                            detail.item = join::item(&folder.name, &detail.item);
                            detail
                        })
                })
                .collect(),
        }
    }

    /// Latest state for a known account. Removal makes it absent immediately.
    pub fn account_synchronization_view(&self, id: &AccountId) -> Option<Arc<AccountView>> {
        self.connections().account_synchronization_view(id)
    }

    /// Survives worker replacement. Removing the account closes its publication channel.
    pub fn subscribe_account_synchronization_view(
        &self,
        id: &AccountId,
    ) -> Option<ViewSubscription<AccountView>> {
        self.connections()
            .subscribe_account_synchronization_view(id)
    }

    /// The questions of every running folder.
    async fn deletions(
        &self,
        selected: &Selected,
    ) -> EngineResult<Vec<(selected::Folder, Vec<DeletionRequest>)>> {
        let mut parts = Vec::new();
        let mut result = Ok(());
        for folder in selected.folders() {
            let connections = self.connections();
            match connections
                .pending_deletions(folder.connection.clone())
                .await
            {
                Ok(part) => parts.push((folder, part)),
                Err(error) => result = Err(error),
            }
        }
        if parts.is_empty() {
            result?;
        }
        Ok(parts)
    }

    /// The connection that holds `item`, and the item as it knows it.
    async fn locate(
        &self,
        account_id: AccountId,
        item: SynchronizationItem,
    ) -> EngineResult<(AccountId, SynchronizationItem)> {
        let selected = match self.folders(&account_id) {
            Folders::Single(connection) => return Ok((connection, item)),
            Folders::Selected(selected) => selected,
        };
        if let Some(found) = selected.locate(&item) {
            return Ok(found);
        }
        if let Some(id) = &item.item_id {
            let connection = self.holder(account_id, id).await?;
            return Ok((connection, item));
        }
        let holds = |connection: &AccountId| {
            let view = self.inner.views.part(connection);
            view.and_then(|view| view.root.clone()).is_some_and(|root| {
                root.pending
                    .iter()
                    .any(|pending| crate::orchestrator::same_item(&pending.item, &item))
            })
        };
        let connection = selected.connections().into_iter().find(holds);
        connection
            .map(|connection| (connection, item.clone()))
            .ok_or_else(|| {
                super::synchronization::error(SynchronizationErrorKind::InvalidObservation)
            })
    }

    /// The connection whose Inventory assigned `item`.
    async fn holder(&self, account_id: AccountId, item: &ItemId) -> EngineResult<AccountId> {
        let selected = match self.folders(&account_id) {
            Folders::Single(connection) => return Ok(connection),
            Folders::Selected(selected) => selected,
        };
        let mut started = false;
        for connection in selected.connections() {
            let Some(session) = self.inner.session(&connection).await else {
                continue;
            };
            started = true;
            let detectors = session.detectors.clone();
            drop(session);
            let selector = crate::detectors::ItemSelector::Item(item.clone());
            let found = self
                .runtime()
                .spawn_blocking(move || detectors.current_item(&selector))
                .await
                .map_err(|_| EngineError::new(EngineErrorKind::Internal))?;
            if matches!(found, Ok(Some(_))) {
                return Ok(connection);
            }
        }
        Err(if started {
            super::synchronization::error(SynchronizationErrorKind::InvalidObservation)
        } else {
            not_started()
        })
    }

    /// Disconnects one account by deleting its local credentials and metadata.
    /// No local/remote files are deleted and Google authorization is not revoked.
    /// Stops synchronization and cancels folder browsing and pending reauthorization.
    /// Waits for in-flight mutations and credential writes before removing the account.
    /// An unidentified sign-in can still exclude removal until its identity is resolved.
    /// Dropping the future does not roll back a durable removal already started.
    pub async fn disconnect_account(
        &self,
        request: RemoveAccountRequest,
    ) -> EngineResult<RemoveAccountResult> {
        let inner = self.inner.clone();
        self.runtime()
            .spawn(async move {
                let account_id = request.account_id.clone();
                let selected = inner.manager.selected(&account_id);
                let _transition = match &selected {
                    Some(selected) => Some(selected.transition.lock().await),
                    None => None,
                };
                // The account itself comes first: its own queries and sign-in end with it.
                let mut connections = vec![account_id.clone()];
                connections.extend(selected.iter().flat_map(|selected| selected.connections()));
                let accounts = inner.accounts.clone();
                let removed = close(&inner, &connections, || async move {
                    accounts.remove(request).await.map_err(EngineError::from)
                })
                .await;
                if removed.is_ok() {
                    inner.manager.0.lock().unwrap().remove(&account_id);
                }
                removed
            })
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
    }
}

/// Stops `connections`, runs `remove` once all of them have drained, and forgets them if it
/// succeeds. They share a sign-in, so none may still be using it when it is removed.
async fn close<T, F: std::future::Future<Output = EngineResult<T>>>(
    inner: &Arc<Inner>,
    connections: &[AccountId],
    remove: impl FnOnce() -> F,
) -> EngineResult<T> {
    for connection in connections {
        let worker = {
            let sessions = inner.synchronizations.lock().await;
            let session = sessions.get(connection);
            session.map(|session| session.orchestrator.clone())
        };
        if let Some(worker) = worker.filter(|worker| !worker.stopping()) {
            worker.refused_references().await;
        }
    }
    // Serialize removal against scope replacement, and release operation leases first.
    let owned: Vec<_> = connections
        .iter()
        .map(|connection| (connection, inner.ownership.account(connection)))
        .collect();
    // The transition and admission locks prevent new account work from
    // slipping in between draining and durable removal.
    let mut held = Vec::new();
    let mut roots = Vec::new();
    for (connection, ownership) in &owned {
        held.push((
            ownership.transition.lock().await,
            ownership.admission.lock().await,
        ));
        ownership.cancel_queries.send_replace(());
        inner.cancel_reauthorization(connection);
        let session = inner
            .synchronizations
            .lock()
            .await
            .get(*connection)
            .cloned();
        if let Some(session) = session {
            session.stop().await;
            roots.push(session.orchestrator.config().roots.local_root.clone());
        }
        drop(ownership.gate.write().await);
    }
    let result = remove().await;
    if result.is_ok() {
        for (connection, ownership) in &owned {
            inner.synchronizations.lock().await.remove(*connection);
            inner.providers.forget_account(connection);
            if let Some(selected) = inner.manager.selected(connection) {
                selected.moves.forget(connection);
            }
            inner.views.remove(connection);
            ownership.synchronization_changed.send_replace(None);
        }
        // A folder that cannot be cleaned up now keeps its private directory, which is harmless.
        let storage = inner.synchronization_directory.clone();
        let _ = tokio::task::spawn_blocking(move || {
            for root in roots {
                let _ = super::scope::release(&root, &storage);
            }
        })
        .await;
    }
    result
}
