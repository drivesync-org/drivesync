//! The interface's only access to synchronization.
//!
//! The windowed interface talks to synchronization through [`EngineClient`] alone, so
//! that it does not know whether the Engine runs in this process or in the background
//! service, reached over D-Bus (see [`contract`]).
//!
//! Background duties that keep running with the window closed (desktop integration,
//! system conditions, restoration of saved scopes) live next to the Engine. In process
//! they reach it through [`EngineClient::service_engine`]; with a separate service that
//! returns `None`, because the service performs them on its own.
use drivesync_engine::{
    conflicts::{ConflictError, ConflictResolutionStatus, ConflictSummary, ResolveConflictRequest},
    models::{Id, Path},
    sync_view::{AccountView, EngineView, ViewSubscription},
    AccountId, BeginSignInRequest, BeginSignInResult, CancelSignInRequest, CancelSignInResult,
    DeletionRequest, Engine, EngineResult, FinishSignInRequest, FinishSignInResult,
    ListAccountsRequest, ListAccountsResult, ListRemoteFoldersRequest, PerformanceSettings,
    ProviderId, RecentActivity, RemoteFolder, RemoteFolderPage, RemoveAccountRequest,
    RemoveAccountResult, SelectedFoldersRequest, SelectedFoldersResult, SelectedFoldersView,
    StartSynchronizationRequest, SynchronizationFailureDetail, SynchronizationItem,
    SynchronizationPreferences, SynchronizationStatus, UpdateAccountRequest, UpdateAccountResult,
};
use std::{rc::Rc, sync::Arc};

mod answers;
mod bus;
pub(crate) mod contract;

use adw::gtk::gio;
use bus::Bus;
use drivesync_engine::{EngineError, EngineErrorKind, SynchronizationErrorKind};
use serde::{de::DeserializeOwned, Serialize};

/// Cheap to clone; every clone reaches the same synchronization service.
#[derive(Clone)]
pub(crate) struct EngineClient {
    backend: Backend,
    answers: answers::Answers,
}

#[derive(Clone)]
enum Backend {
    InProcess(Engine),
    Bus(Rc<Bus>),
}

/// Error for a service that cannot be reached or answered with something unreadable.
pub(crate) fn unavailable() -> EngineError {
    EngineError {
        kind: EngineErrorKind::Internal,
        retryable: true,
        message: "The synchronization service is unavailable.".to_owned(),
        recovery_url: None,
    }
}

async fn engine_call<A: Serialize, T: DeserializeOwned>(
    bus: &Bus,
    method: &str,
    arguments: &A,
) -> EngineResult<T> {
    bus.call::<_, EngineResult<T>>(method, arguments)
        .await
        .unwrap_or_else(|| Err(unavailable()))
}

async fn conflict_call<A: Serialize, T: DeserializeOwned>(
    bus: &Bus,
    method: &str,
    arguments: &A,
) -> Result<T, ConflictError> {
    bus.call::<_, Result<T, ConflictError>>(method, arguments)
        .await
        .unwrap_or(Err(ConflictError::Unavailable))
}

/// Runs the in-process call or the D-Bus method with the same arguments.
macro_rules! route {
    ($self:ident, $kind:ident, $method:literal, ($($argument:expr),*), $engine:ident => $call:expr) => {
        match &$self.backend {
            Backend::InProcess($engine) => $call,
            Backend::Bus(bus) => $kind(bus, $method, &($($argument,)*)).await,
        }
    };
}

impl EngineClient {
    /// A client of the Engine running in this process.
    pub(crate) fn in_process(engine: Engine) -> Self {
        Self {
            backend: Backend::InProcess(engine),
            answers: Default::default(),
        }
    }

    /// A client of the service owning `name` on the session bus, or `None` when no
    /// service answers there.
    pub(crate) async fn connect(name: &str) -> Option<Self> {
        let connection = gio::bus_get_future(gio::BusType::Session).await.ok()?;
        Self::connect_on(connection, name).await
    }

    /// A client of the service owning `name` on `connection`.
    pub(crate) async fn connect_on(connection: gio::DBusConnection, name: &str) -> Option<Self> {
        Some(Self {
            backend: Backend::Bus(Bus::connect(connection, name).await?),
            answers: Default::default(),
        })
    }

    /// The Engine for background duties when it runs in this process. The interface
    /// never synchronizes through it.
    pub(crate) fn service_engine(&self) -> Option<&Engine> {
        match &self.backend {
            Backend::InProcess(engine) => Some(engine),
            Backend::Bus(_) => None,
        }
    }

    /// Stops synchronization safely and ends the service. In process the Engine stays
    /// open for the caller to drop.
    pub(crate) async fn quit_service(&self) {
        match &self.backend {
            Backend::InProcess(engine) => crate::service::stop(engine).await,
            Backend::Bus(bus) => {
                let _: Option<serde_json::Value> = bus.call(contract::QUIT, &()).await;
            }
        }
    }

    /// Publishes the local folder of an account to desktop integration, or its selected folders
    /// with their names.
    pub(crate) fn publish_root(
        &self,
        account: &AccountId,
        path: Option<&std::path::Path>,
        folders: &[(String, std::path::PathBuf)],
    ) {
        match &self.backend {
            Backend::InProcess(_) => {
                crate::services::desktop_integration::configured_root(account, path, folders)
            }
            Backend::Bus(bus) => bus.notify(
                contract::PUBLISH_ROOT,
                (
                    account.clone(),
                    path.map(std::path::Path::to_path_buf),
                    folders.to_vec(),
                ),
            ),
        }
    }

    /// Applies the indicator privacy choice to desktop integration.
    pub(crate) fn share_details(
        &self,
        desktop: &crate::services::desktop_integration::Slot,
        value: bool,
    ) {
        match &self.backend {
            Backend::InProcess(_) => {
                crate::services::desktop_integration::set_share_details(desktop, value)
            }
            Backend::Bus(bus) => bus.notify(contract::SHARE_DETAILS, (value,)),
        }
    }

    /// Applies the choice of showing service logos on synchronized folders.
    pub(crate) fn show_service_logos(
        &self,
        desktop: &crate::services::desktop_integration::Slot,
        value: bool,
    ) {
        match &self.backend {
            Backend::InProcess(_) => {
                crate::services::desktop_integration::set_service_logos(desktop, value)
            }
            Backend::Bus(bus) => bus.notify(contract::SHOW_SERVICE_LOGOS, (value,)),
        }
    }

    /// Applies the choice of showing the state on synchronized folders.
    pub(crate) fn show_folder_status(
        &self,
        desktop: &crate::services::desktop_integration::Slot,
        value: bool,
    ) {
        match &self.backend {
            Backend::InProcess(_) => {
                crate::services::desktop_integration::set_folder_status(desktop, value)
            }
            Backend::Bus(bus) => bus.notify(contract::SHOW_FOLDER_STATUS, (value,)),
        }
    }

    /// Entries that another cloud folder left in the local folder of `value`, which its
    /// synchronization would mix with the chosen one. Zero also when that cannot be told:
    /// the answer only serves to warn, and saving makes every check of its own.
    pub(crate) async fn leftover_items(
        &self,
        value: &crate::services::configuration::Configuration,
    ) -> usize {
        match &self.backend {
            Backend::InProcess(engine) => {
                crate::services::configuration::leftover_items(engine, value).await
            }
            Backend::Bus(bus) => bus
                .call(contract::LEFTOVER_ITEMS, &(value,))
                .await
                .unwrap_or_default(),
        }
    }

    /// Tells desktop integration that account names or the account list changed.
    pub(crate) async fn accounts_changed(
        &self,
        desktop: &crate::services::desktop_integration::Slot,
    ) {
        match &self.backend {
            Backend::InProcess(engine) => {
                crate::services::desktop_integration::refresh_accounts(desktop, engine).await
            }
            Backend::Bus(bus) => {
                let _: Option<serde_json::Value> = bus.call(contract::ACCOUNTS_CHANGED, &()).await;
            }
        }
    }

    pub(crate) async fn list_accounts(
        &self,
        request: ListAccountsRequest,
    ) -> EngineResult<ListAccountsResult> {
        route!(self, engine_call, "ListAccounts", (request), engine =>
            engine.list_accounts(request).await)
    }

    pub(crate) async fn update_account(
        &self,
        request: UpdateAccountRequest,
    ) -> EngineResult<UpdateAccountResult> {
        route!(self, engine_call, "UpdateAccount", (request), engine =>
            engine.update_account(request).await)
    }

    pub(crate) async fn disconnect_account(
        &self,
        request: RemoveAccountRequest,
    ) -> EngineResult<RemoveAccountResult> {
        route!(self, engine_call, "DisconnectAccount", (request), engine =>
            engine.disconnect_account(request).await)
    }

    pub(crate) async fn begin_sign_in(
        &self,
        request: BeginSignInRequest,
    ) -> EngineResult<BeginSignInResult> {
        route!(self, engine_call, "BeginSignIn", (request), engine =>
            engine.begin_sign_in(request).await)
    }

    pub(crate) async fn begin_sign_in_with_credentials(
        &self,
        request: BeginSignInRequest,
        file: std::path::PathBuf,
    ) -> EngineResult<BeginSignInResult> {
        route!(self, engine_call, "BeginSignInWithCredentials", (request, file), engine =>
            engine.begin_sign_in_with_credentials(request, file).await)
    }

    pub(crate) async fn validate_credentials(
        &self,
        provider: ProviderId,
        file: std::path::PathBuf,
    ) -> EngineResult<()> {
        route!(self, engine_call, "ValidateCredentials", (provider, file), engine =>
            engine.validate_credentials(provider, file).await)
    }

    pub(crate) async fn finish_sign_in(
        &self,
        request: FinishSignInRequest,
    ) -> EngineResult<FinishSignInResult> {
        route!(self, engine_call, "FinishSignIn", (request), engine =>
            engine.finish_sign_in(request).await)
    }

    /// Over D-Bus the cancellation is sent without waiting, so the result only says
    /// whether it took effect in process.
    pub(crate) fn cancel_sign_in(&self, request: CancelSignInRequest) -> CancelSignInResult {
        match &self.backend {
            Backend::InProcess(engine) => engine.cancel_sign_in(request),
            Backend::Bus(bus) => {
                bus.notify("CancelSignIn", (request,));
                CancelSignInResult { cancelled: false }
            }
        }
    }

    pub(crate) async fn remote_folder_root(
        &self,
        account_id: AccountId,
    ) -> EngineResult<RemoteFolder> {
        route!(self, engine_call, "RemoteFolderRoot", (account_id), engine =>
            engine.remote_folder_root(account_id).await)
    }

    pub(crate) async fn list_remote_folders(
        &self,
        request: ListRemoteFoldersRequest,
    ) -> EngineResult<RemoteFolderPage> {
        route!(self, engine_call, "ListRemoteFolders", (request), engine =>
            engine.list_remote_folders(request).await)
    }

    pub(crate) async fn remote_folder(
        &self,
        account_id: AccountId,
        id: String,
    ) -> EngineResult<RemoteFolder> {
        route!(self, engine_call, "RemoteFolder", (account_id, id), engine =>
            engine.remote_folder(account_id, id).await)
    }

    pub(crate) async fn configure_synchronization_with_preferences(
        &self,
        request: StartSynchronizationRequest,
        preferences: SynchronizationPreferences,
    ) -> EngineResult<SynchronizationStatus> {
        route!(self, engine_call, "ConfigureSynchronization", (request, preferences), engine =>
            engine.configure_synchronization_with_preferences(request, preferences).await)
    }

    pub(crate) async fn configure_selected_folders(
        &self,
        request: SelectedFoldersRequest,
        preferences: SynchronizationPreferences,
    ) -> EngineResult<SelectedFoldersResult> {
        route!(self, engine_call, "ConfigureSelectedFolders", (request, preferences), engine =>
            engine.configure_selected_folders(request, preferences).await)
    }

    /// The selected folders of the account one by one; `None` when it has a single folder.
    pub(crate) async fn selected_folders(
        &self,
        account_id: AccountId,
    ) -> Option<SelectedFoldersView> {
        match &self.backend {
            Backend::InProcess(engine) => engine.selected_folders(&account_id),
            Backend::Bus(bus) => bus.call("SelectedFolders", &(account_id,)).await.flatten(),
        }
    }

    pub(crate) async fn stop_synchronization(
        &self,
        account_id: AccountId,
    ) -> EngineResult<SynchronizationStatus> {
        route!(self, engine_call, "StopSynchronization", (account_id), engine =>
            engine.stop_synchronization(account_id).await)
    }

    pub(crate) async fn synchronization_status(
        &self,
        account_id: AccountId,
    ) -> EngineResult<SynchronizationStatus> {
        route!(self, engine_call, "SynchronizationStatus", (account_id), engine =>
            engine.synchronization_status(account_id).await)
    }

    /// Settings are validated here so that the answer does not wait for the service.
    pub(crate) fn set_performance(&self, settings: PerformanceSettings) -> EngineResult<()> {
        match &self.backend {
            Backend::InProcess(engine) => engine.set_performance(settings),
            Backend::Bus(bus) => {
                if !settings.is_valid() {
                    return Err(EngineError {
                        kind: EngineErrorKind::Synchronization(
                            SynchronizationErrorKind::InvalidConfiguration,
                        ),
                        retryable: false,
                        message: "Invalid performance settings.".to_owned(),
                        recovery_url: None,
                    });
                }
                bus.notify("SetPerformance", (settings,));
                Ok(())
            }
        }
    }

    pub(crate) fn synchronization_view(&self) -> Arc<EngineView> {
        match &self.backend {
            Backend::InProcess(engine) => engine.synchronization_view(),
            Backend::Bus(bus) => bus.engine_view(),
        }
    }

    pub(crate) fn account_synchronization_view(&self, id: &AccountId) -> Option<Arc<AccountView>> {
        match &self.backend {
            Backend::InProcess(engine) => engine.account_synchronization_view(id),
            Backend::Bus(bus) => bus.account_view(id),
        }
    }

    pub(crate) fn subscribe_synchronization_view(&self) -> ViewSubscription<EngineView> {
        match &self.backend {
            Backend::InProcess(engine) => engine.subscribe_synchronization_view(),
            Backend::Bus(bus) => bus.subscribe_engine_view(),
        }
    }

    pub(crate) fn subscribe_account_synchronization_view(
        &self,
        id: &AccountId,
    ) -> Option<ViewSubscription<AccountView>> {
        match &self.backend {
            Backend::InProcess(engine) => engine.subscribe_account_synchronization_view(id),
            Backend::Bus(bus) => bus.subscribe_account_view(id),
        }
    }

    pub(crate) fn synchronization_failure_details(
        &self,
        id: &AccountId,
    ) -> Vec<SynchronizationFailureDetail> {
        match &self.backend {
            Backend::InProcess(engine) => engine.synchronization_failure_details(id),
            Backend::Bus(bus) => bus.failures(id),
        }
    }

    pub(crate) async fn recent_synchronization_activity(
        &self,
        account_id: AccountId,
        limit: usize,
    ) -> EngineResult<Vec<RecentActivity>> {
        route!(self, engine_call, "RecentSynchronizationActivity", (account_id, limit), engine =>
            engine.recent_synchronization_activity(account_id, limit).await)
    }

    pub(crate) async fn list_conflicts(
        &self,
        account_id: AccountId,
    ) -> Result<Vec<ConflictSummary>, ConflictError> {
        route!(self, conflict_call, "ListConflicts", (account_id), engine =>
            engine.list_conflicts(account_id).await)
    }

    pub(crate) async fn conflict_resolution_status(
        &self,
        account_id: AccountId,
        conflict_id: Id,
    ) -> Result<ConflictResolutionStatus, ConflictError> {
        route!(self, conflict_call, "ConflictResolutionStatus", (account_id, conflict_id), engine =>
            engine.conflict_resolution_status(account_id, conflict_id).await)
    }

    pub(crate) async fn resolve_conflict(
        &self,
        request: ResolveConflictRequest,
    ) -> Result<(), ConflictError> {
        route!(self, conflict_call, "ResolveConflict", (request), engine =>
            engine.resolve_conflict(request).await)
    }

    pub(crate) async fn retry_verification(&self, account_id: AccountId) -> EngineResult<()> {
        route!(self, engine_call, "RetryVerification", (account_id), engine =>
            engine.retry_verification(account_id).await)
    }

    /// Waits for the user to answer the keyring.
    pub(crate) async fn unlock_credentials(&self, account_id: AccountId) -> EngineResult<()> {
        route!(self, engine_call, "UnlockCredentials", (account_id), engine =>
            engine.unlock_credentials(account_id).await)
    }

    pub(crate) async fn compare_again(
        &self,
        account_id: AccountId,
        item: SynchronizationItem,
    ) -> EngineResult<()> {
        route!(self, engine_call, "CompareAgain", (account_id, item), engine =>
            engine.compare_again(account_id, item).await)
    }

    pub(crate) async fn dismiss_problem(
        &self,
        account_id: AccountId,
        item: SynchronizationItem,
    ) -> EngineResult<bool> {
        route!(self, engine_call, "DismissProblem", (account_id, item), engine =>
            engine.dismiss_problem(account_id, item).await)
    }

    pub(crate) async fn pending_deletions(
        &self,
        account_id: AccountId,
    ) -> EngineResult<Vec<DeletionRequest>> {
        route!(self, engine_call, "PendingDeletions", (account_id), engine =>
            engine.pending_deletions(account_id).await)
    }

    pub(crate) async fn answer_deletions(
        &self,
        account_id: AccountId,
        ids: Vec<String>,
        allow: bool,
    ) -> EngineResult<bool> {
        route!(self, engine_call, "AnswerDeletions", (account_id, ids, allow), engine =>
            engine.answer_deletions(account_id, ids, allow).await)
    }

    /// Remembers an accepted answer until the items are asked about again.
    pub(crate) fn deletions_answered(
        &self,
        account: &AccountId,
        batch: &[DeletionRequest],
        allow: bool,
    ) {
        self.answers.record(account, batch, allow);
    }

    pub(crate) fn deletions_asked(&self, account: &AccountId, batch: &[DeletionRequest]) {
        self.answers.forget(account, batch);
    }

    /// What the user answered in this window about the deletion of `path`.
    pub(crate) fn deletion_answer(
        &self,
        account: &AccountId,
        path: &std::path::Path,
    ) -> Option<bool> {
        self.answers.get(account, path)
    }

    pub(crate) async fn materialize_path(&self, path: Path) -> EngineResult<Path> {
        route!(self, engine_call, "MaterializePath", (path), engine =>
            engine.materialize_path(path).await)
    }

    pub(crate) async fn native_reference_url(&self, path: Path) -> EngineResult<String> {
        route!(self, engine_call, "NativeReferenceUrl", (path), engine =>
            engine.native_reference_url(path).await)
    }
}

#[cfg(test)]
mod tests;
