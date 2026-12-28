//! Account manager: the only path between the application and the synchronizations of an account.
//!
//! An account is a list of synchronized folders. Each entry is one independent connection, with
//! its own session, Inventory, observers and worker, which live in the sibling modules and know
//! nothing about the list. The manager creates and removes those connections, forwards commands,
//! joins their state into one account and keeps the shared sign-in until the last one has
//! drained. It never reads, compares or transfers files.
use super::{synchronization::SynchronizationMonitor, *};
use crate::{
    conflicts::{ConflictError, ConflictResolutionStatus, ConflictSummary, ResolveConflictRequest},
    models::{Id, ItemId, Path},
    sync_view::{AccountView, ItemCatalog, ViewSubscription},
    synchronization::*,
    DeletionRequest,
};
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

/// The synchronized folders of one account, by the identity of their connections.
struct Folders(Vec<AccountId>);

impl Folders {
    /// A single folder keeps the identity of its account, so everything recorded for the
    /// account, such as its sign-in, Inventory, change cursor and references, stays valid.
    fn single(account: &AccountId) -> Self {
        Self(vec![account.clone()])
    }

    fn only(self) -> AccountId {
        self.0.into_iter().next().expect("an account has a folder")
    }
}

impl Engine {
    pub(super) fn connections(&self) -> Connections {
        Connections {
            inner: self.inner.clone(),
        }
    }

    fn folders(&self, account: &AccountId) -> Folders {
        Folders::single(account)
    }

    /// Starts one bounded coordination worker for an explicitly configured account.
    /// Identical running configuration is idempotent; changing an active scope requires stopping it.
    /// Read-only producers start immediately; mutations still require an executable Analyzer plan.
    pub async fn start_synchronization(
        &self,
        mut request: StartSynchronizationRequest,
    ) -> EngineResult<SynchronizationStatus> {
        request.account_id = self.folders(&request.account_id).only();
        self.connections().start_synchronization(request).await
    }

    /// Applies saved roots independently of observers. A scope change drains the old worker
    /// before the new scope can admit operations. Configuring the scope enables recoverable
    /// trash propagation with explicit deletion review for confirmed replicas, including after restoration.
    pub async fn configure_synchronization(
        &self,
        mut request: StartSynchronizationRequest,
    ) -> EngineResult<SynchronizationStatus> {
        request.account_id = self.folders(&request.account_id).only();
        self.connections().configure_synchronization(request).await
    }

    /// Observes one account without configuring or starting a worker.
    pub fn monitor_synchronization(&self, account_id: AccountId) -> SynchronizationMonitor {
        self.connections()
            .monitor_synchronization(self.folders(&account_id).only())
    }

    /// Starts an exact scope with explicit permission to associate equivalent preexisting replicas.
    /// Permission lasts only for this worker session.
    pub async fn start_synchronization_with_initial_association(
        &self,
        mut request: StartSynchronizationRequest,
    ) -> EngineResult<SynchronizationStatus> {
        request.account_id = self.folders(&request.account_id).only();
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
        request.account_id = self.folders(&request.account_id).only();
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
        request.account_id = self.folders(&request.account_id).only();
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
        self.connections()
            .stop_synchronization(self.folders(&account_id).only())
            .await
    }

    /// Attests captured replica convergence without equating an idle queue with completion.
    /// Busy/unreadable Inventory or a replaced root returns an error rather than partial proof.
    pub async fn synchronization_audit(
        &self,
        account_id: AccountId,
    ) -> EngineResult<SynchronizationAudit> {
        self.connections()
            .synchronization_audit(self.folders(&account_id).only())
            .await
    }

    /// Reads both replicas of the account completely, verifies them again and gives every item
    /// that failed another attempt now. Requests no effect of its own: differences follow the
    /// ordinary analysis, policy and consent.
    pub async fn retry_verification(&self, account_id: AccountId) -> EngineResult<()> {
        self.connections()
            .retry_verification(self.folders(&account_id).only())
            .await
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
        self.connections()
            .compare_again(self.folders(&account_id).only(), item)
            .await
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
        self.connections()
            .dismiss_problem(self.folders(&account_id).only(), item)
            .await
    }

    /// Returns the newest confirmed user-visible effects for the account's configured roots.
    pub async fn recent_synchronization_activity(
        &self,
        account_id: AccountId,
        limit: usize,
    ) -> EngineResult<Vec<RecentActivity>> {
        self.connections()
            .recent_synchronization_activity(self.folders(&account_id).only(), limit)
            .await
    }

    /// Latest account status without I/O, authentication, or a connectivity claim.
    pub async fn synchronization_status(
        &self,
        account_id: AccountId,
    ) -> EngineResult<SynchronizationStatus> {
        self.connections()
            .synchronization_status(self.folders(&account_id).only())
            .await
    }

    /// Subscribes to the latest state of an existing worker, usable from a GLib executor.
    pub async fn subscribe_synchronization(
        &self,
        account_id: AccountId,
    ) -> EngineResult<SynchronizationSubscription> {
        self.connections()
            .subscribe_synchronization(self.folders(&account_id).only())
            .await
    }

    /// Reads durable conflicts after the selected scope has been configured, including after restart.
    pub async fn list_conflicts(
        &self,
        account_id: AccountId,
    ) -> Result<Vec<ConflictSummary>, ConflictError> {
        self.connections()
            .list_conflicts(self.folders(&account_id).only())
            .await
    }

    /// Checks the exact conflict identity, including records retired by verified convergence.
    pub async fn conflict_resolution_status(
        &self,
        account_id: AccountId,
        conflict_id: Id,
    ) -> Result<ConflictResolutionStatus, ConflictError> {
        self.connections()
            .conflict_resolution_status(self.folders(&account_id).only(), conflict_id)
            .await
    }

    /// Records one explicit choice for a reviewed revision. Actual I/O rechecks both replicas.
    pub async fn resolve_conflict(
        &self,
        mut request: ResolveConflictRequest,
    ) -> Result<(), ConflictError> {
        request.account_id = self.folders(&request.account_id).only();
        self.connections().resolve_conflict(request).await
    }

    /// Lists only unanswered, current proposals in the active account scope.
    pub async fn pending_deletions(
        &self,
        account_id: AccountId,
    ) -> EngineResult<Vec<DeletionRequest>> {
        self.connections()
            .pending_deletions(self.folders(&account_id).only())
            .await
    }

    /// Rejects the whole answer if any ID has expired; approval never covers later proposals.
    pub async fn answer_deletions(
        &self,
        account_id: AccountId,
        ids: Vec<String>,
        allow: bool,
    ) -> EngineResult<bool> {
        self.connections()
            .answer_deletions(self.folders(&account_id).only(), ids, allow)
            .await
    }

    /// Returns all known items in a started account scope, including deferred and remote-only
    /// items. None means no session. A stopped session retains facts but makes no fresh sync claim.
    /// No provider request or filesystem scan is initiated by this read-only query.
    pub async fn item_synchronization_states(
        &self,
        account_id: AccountId,
    ) -> EngineResult<Option<ItemCatalog>> {
        self.connections()
            .item_synchronization_states(self.folders(&account_id).only())
            .await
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
        self.connections()
            .path_synchronization_states(self.folders(&account_id).only(), paths)
            .await
    }

    /// Change retrieval policy without restarting the worker or evicting local content.
    /// Applications persist this choice with their existing synchronization configuration.
    pub async fn set_on_demand(&self, account_id: AccountId, enabled: bool) -> EngineResult<()> {
        self.connections()
            .set_on_demand(self.folders(&account_id).only(), enabled)
            .await
    }

    /// Materialize one associated logical item and return its confirmed absolute content path.
    /// An attempt that will be repeated by itself, as after a lost connection, is not a failure:
    /// the caller keeps waiting until the content arrives or the request is given up.
    /// Concurrent calls coalesce through the account worker. A caller that stops waiting does not
    /// cancel an admitted durable operation; `cancel_materialization` does. Descriptors never establish an association by themselves.
    pub async fn materialize(&self, account_id: AccountId, item_id: ItemId) -> EngineResult<Path> {
        self.connections()
            .materialize(self.folders(&account_id).only(), item_id)
            .await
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
        self.connections()
            .cancel_materialization(self.folders(&account_id).only(), item_id)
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
        self.connections()
            .synchronization_failure_details(&self.folders(id).only())
    }

    /// Latest state for a known account. Removal makes it absent immediately.
    pub fn account_synchronization_view(&self, id: &AccountId) -> Option<Arc<AccountView>> {
        self.connections()
            .account_synchronization_view(&self.folders(id).only())
    }

    /// Survives worker replacement. Removing the account closes its publication channel.
    pub fn subscribe_account_synchronization_view(
        &self,
        id: &AccountId,
    ) -> Option<ViewSubscription<AccountView>> {
        self.connections()
            .subscribe_account_synchronization_view(&self.folders(id).only())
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
                let worker = {
                    let sessions = inner.synchronizations.lock().await;
                    let session = sessions.get(&request.account_id);
                    session.map(|session| session.orchestrator.clone())
                };
                if let Some(worker) = worker.filter(|worker| !worker.stopping()) {
                    worker.refused_references().await;
                }
                // Serialize removal against scope replacement, and release operation leases first.
                let account_id = request.account_id.clone();
                let ownership = inner.ownership.account(&account_id);
                let _transition = ownership.transition.lock().await;
                let _admission = ownership.admission.lock().await;
                ownership.cancel_queries.send_replace(());
                inner.cancel_reauthorization(&account_id);
                let session = inner
                    .synchronizations
                    .lock()
                    .await
                    .get(&account_id)
                    .cloned();
                if let Some(session) = session {
                    session.stop().await;
                }
                // The transition and admission locks prevent new account work from
                // slipping in between draining and durable removal.
                drop(ownership.gate.write().await);
                let result = inner
                    .accounts
                    .remove(request)
                    .await
                    .map_err(EngineError::from);
                if result.is_ok() {
                    inner.synchronizations.lock().await.remove(&account_id);
                    inner.providers.forget_account(&account_id);
                    inner.views.remove(&account_id);
                    ownership.synchronization_changed.send_replace(None);
                }
                result
            })
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
    }
}
