//! The interface's only access to synchronization.
//!
//! The windowed interface talks to synchronization through [`EngineClient`] alone, so
//! that the Engine can move to a background service process without the interface
//! knowing where it runs. Today the client holds the Engine of this process; a D-Bus
//! implementation of the same methods replaces it when the service is split out.
//!
//! Background duties that keep running with the window closed (desktop integration,
//! system conditions, restoration of saved scopes) move to the service with the Engine.
//! Until then they reach it through [`EngineClient::service_engine`]. The interface uses it
//! only to tell desktop integration that accounts changed, which the service will notice
//! on its own once it owns both.
use drivesync_engine::{
    conflicts::{ConflictError, ConflictResolutionStatus, ConflictSummary, ResolveConflictRequest},
    models::{Id, Path},
    sync_view::{AccountView, EngineView, ViewSubscription},
    AccountId, BeginGoogleSignInRequest, BeginGoogleSignInResult, CancelGoogleSignInRequest,
    CancelGoogleSignInResult, DeletionRequest, Engine, EngineResult, FinishGoogleSignInRequest,
    FinishGoogleSignInResult, ListAccountsRequest, ListAccountsResult, ListRemoteFoldersRequest,
    PerformanceSettings, RecentActivity, RemoteFolder, RemoteFolderPage, RemoveAccountRequest,
    RemoveAccountResult, StartSynchronizationRequest, SynchronizationFailureDetail,
    SynchronizationPreferences, SynchronizationStatus, UpdateAccountRequest, UpdateAccountResult,
};
use std::sync::Arc;

/// Cheap to clone; every clone reaches the same synchronization service.
#[derive(Clone)]
pub(crate) struct EngineClient {
    engine: Engine,
}

impl EngineClient {
    /// A client of the Engine running in this process.
    pub(crate) fn in_process(engine: Engine) -> Self {
        Self { engine }
    }

    /// The Engine for background duties that move to the service with it. The
    /// interface never calls this.
    pub(crate) fn service_engine(&self) -> &Engine {
        &self.engine
    }

    pub(crate) async fn list_accounts(
        &self,
        request: ListAccountsRequest,
    ) -> EngineResult<ListAccountsResult> {
        self.engine.list_accounts(request).await
    }

    pub(crate) async fn update_account(
        &self,
        request: UpdateAccountRequest,
    ) -> EngineResult<UpdateAccountResult> {
        self.engine.update_account(request).await
    }

    pub(crate) async fn disconnect_account(
        &self,
        request: RemoveAccountRequest,
    ) -> EngineResult<RemoveAccountResult> {
        self.engine.disconnect_account(request).await
    }

    pub(crate) async fn begin_google_sign_in(
        &self,
        request: BeginGoogleSignInRequest,
    ) -> EngineResult<BeginGoogleSignInResult> {
        self.engine.begin_google_sign_in(request).await
    }

    pub(crate) async fn begin_personal_google_sign_in(
        &self,
        request: BeginGoogleSignInRequest,
        file: std::path::PathBuf,
    ) -> EngineResult<BeginGoogleSignInResult> {
        self.engine
            .begin_personal_google_sign_in(request, file)
            .await
    }

    pub(crate) async fn validate_personal_google_credentials(
        &self,
        file: std::path::PathBuf,
    ) -> EngineResult<()> {
        self.engine.validate_personal_google_credentials(file).await
    }

    pub(crate) async fn finish_google_sign_in(
        &self,
        request: FinishGoogleSignInRequest,
    ) -> EngineResult<FinishGoogleSignInResult> {
        self.engine.finish_google_sign_in(request).await
    }

    pub(crate) fn cancel_google_sign_in(
        &self,
        request: CancelGoogleSignInRequest,
    ) -> CancelGoogleSignInResult {
        self.engine.cancel_google_sign_in(request)
    }

    pub(crate) async fn remote_folder_root(
        &self,
        account_id: AccountId,
    ) -> EngineResult<RemoteFolder> {
        self.engine.remote_folder_root(account_id).await
    }

    pub(crate) async fn list_remote_folders(
        &self,
        request: ListRemoteFoldersRequest,
    ) -> EngineResult<RemoteFolderPage> {
        self.engine.list_remote_folders(request).await
    }

    pub(crate) async fn remote_folder(
        &self,
        account_id: AccountId,
        id: String,
    ) -> EngineResult<RemoteFolder> {
        self.engine.remote_folder(account_id, id).await
    }

    pub(crate) async fn configure_synchronization_with_preferences(
        &self,
        request: StartSynchronizationRequest,
        preferences: SynchronizationPreferences,
    ) -> EngineResult<SynchronizationStatus> {
        self.engine
            .configure_synchronization_with_preferences(request, preferences)
            .await
    }

    pub(crate) async fn stop_synchronization(
        &self,
        account_id: AccountId,
    ) -> EngineResult<SynchronizationStatus> {
        self.engine.stop_synchronization(account_id).await
    }

    pub(crate) async fn synchronization_status(
        &self,
        account_id: AccountId,
    ) -> EngineResult<SynchronizationStatus> {
        self.engine.synchronization_status(account_id).await
    }

    pub(crate) fn set_performance(&self, settings: PerformanceSettings) -> EngineResult<()> {
        self.engine.set_performance(settings)
    }

    pub(crate) fn synchronization_view(&self) -> Arc<EngineView> {
        self.engine.synchronization_view()
    }

    pub(crate) fn account_synchronization_view(&self, id: &AccountId) -> Option<Arc<AccountView>> {
        self.engine.account_synchronization_view(id)
    }

    pub(crate) fn subscribe_synchronization_view(&self) -> ViewSubscription<EngineView> {
        self.engine.subscribe_synchronization_view()
    }

    pub(crate) fn subscribe_account_synchronization_view(
        &self,
        id: &AccountId,
    ) -> Option<ViewSubscription<AccountView>> {
        self.engine.subscribe_account_synchronization_view(id)
    }

    pub(crate) fn synchronization_failure_details(
        &self,
        id: &AccountId,
    ) -> Vec<SynchronizationFailureDetail> {
        self.engine.synchronization_failure_details(id)
    }

    pub(crate) async fn recent_synchronization_activity(
        &self,
        account_id: AccountId,
        limit: usize,
    ) -> EngineResult<Vec<RecentActivity>> {
        self.engine
            .recent_synchronization_activity(account_id, limit)
            .await
    }

    pub(crate) async fn list_conflicts(
        &self,
        account_id: AccountId,
    ) -> Result<Vec<ConflictSummary>, ConflictError> {
        self.engine.list_conflicts(account_id).await
    }

    pub(crate) async fn conflict_resolution_status(
        &self,
        account_id: AccountId,
        conflict_id: Id,
    ) -> Result<ConflictResolutionStatus, ConflictError> {
        self.engine
            .conflict_resolution_status(account_id, conflict_id)
            .await
    }

    pub(crate) async fn resolve_conflict(
        &self,
        request: ResolveConflictRequest,
    ) -> Result<(), ConflictError> {
        self.engine.resolve_conflict(request).await
    }

    pub(crate) async fn pending_deletions(
        &self,
        account_id: AccountId,
    ) -> EngineResult<Vec<DeletionRequest>> {
        self.engine.pending_deletions(account_id).await
    }

    pub(crate) async fn answer_deletions(
        &self,
        account_id: AccountId,
        ids: Vec<String>,
        allow: bool,
    ) -> EngineResult<bool> {
        self.engine.answer_deletions(account_id, ids, allow).await
    }

    pub(crate) async fn materialize_path(&self, path: Path) -> EngineResult<Path> {
        self.engine.materialize_path(path).await
    }

    pub(crate) async fn native_reference_url(&self, path: Path) -> EngineResult<String> {
        self.engine.native_reference_url(path).await
    }
}
