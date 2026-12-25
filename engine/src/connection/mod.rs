//! Application account connection lifecycle, independent of GTK.
mod conflicts;
mod deletions;
mod folder_mix;
mod items;
mod models;
mod native_references;
mod on_demand;
pub(crate) mod remote_folders;
mod scope;
mod sign_in;
mod synchronization;
mod views;
use crate::{accounts::*, providers::Providers};
// Connection tests drive the Google provider directly.
#[cfg(test)]
use crate::providers::google::*;
pub use models::*;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
pub use synchronization::SynchronizationMonitor;
use tokio::runtime::{Builder, Runtime};

/// Runtime shutdown is safe even when the last Engine is dropped on an async task.
struct Executor(Option<Runtime>);
impl Drop for Executor {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}
struct Inner {
    executor: Executor,
    accounts: Accounts,
    providers: Providers,
    ownership: Arc<ConnectionOwnership>,
    views: Arc<views::Views>,
    attempts: Mutex<HashMap<SignInId, Arc<sign_in::Attempt>>>,
    synchronization_directory: std::path::PathBuf,
    /// Locked only to read or change the map, never while a session opens or drains: that
    /// belongs to the account's `transition`.
    synchronizations: tokio::sync::Mutex<HashMap<AccountId, Arc<synchronization::Session>>>,
    /// Local roots of the accounts whose sessions are still opening.
    opening_roots: Mutex<HashMap<AccountId, std::path::PathBuf>>,
    /// Engine-wide parameters; every session subscribes when it starts.
    performance: tokio::sync::watch::Sender<crate::PerformanceSettings>,
    /// Engine-wide automatic pause, shared by every session.
    pause: tokio::sync::watch::Sender<Option<crate::AutomaticPause>>,
    #[cfg(test)]
    sources_enabled: bool,
}
#[cfg(test)]
impl Inner {
    /// The Google Drive client shared by the registered Google provider.
    fn google_client(&self) -> GoogleDriveClient {
        self.providers
            .get(&crate::ProviderId("google".into()))
            .and_then(|provider| {
                provider
                    .as_any()
                    .downcast_ref::<crate::providers::google::GoogleProvider>()
                    .map(|google| google.client().clone())
            })
            .expect("Google provider is registered")
    }
}
/// Unidentified sign-ins may resolve to any saved account. Other work is account-scoped.
#[derive(Default)]
struct ConnectionOwnership {
    unidentified: Arc<tokio::sync::RwLock<()>>,
    accounts: Mutex<HashMap<AccountId, Arc<AccountOwnership>>>,
}
#[derive(Default)]
struct AccountOwnership {
    /// Held while the account's session starts, stops or is removed. Always taken before
    /// `admission` and the session map, so one account never waits for another.
    transition: Arc<tokio::sync::Mutex<()>>,
    admission: tokio::sync::Mutex<()>,
    gate: Arc<tokio::sync::RwLock<()>>,
    cancel_queries: tokio::sync::watch::Sender<()>,
    synchronization_changed: tokio::sync::watch::Sender<Option<EngineError>>,
}
impl ConnectionOwnership {
    fn account(&self, id: &AccountId) -> Arc<AccountOwnership> {
        self.accounts
            .lock()
            .unwrap()
            .entry(id.clone())
            .or_default()
            .clone()
    }
}
struct ConnectionRemoval {
    _unidentified: tokio::sync::OwnedRwLockWriteGuard<()>,
    _account: tokio::sync::OwnedRwLockWriteGuard<()>,
}
impl RemovalGuard for ConnectionRemoval {}
impl AccountAssociations for ConnectionOwnership {
    fn lock_for_removal(&self, account: &AccountId) -> AccountsResult<Box<dyn RemovalGuard>> {
        let in_use = |_| AccountsFailure::new(AccountsError::AccountInUse);
        Ok(Box::new(ConnectionRemoval {
            _unidentified: self
                .unidentified
                .clone()
                .try_write_owned()
                .map_err(in_use)?,
            _account: self
                .account(account)
                .gate
                .clone()
                .try_write_owned()
                .map_err(in_use)?,
        }))
    }
}
/// Shared application entry point. All public async requests run on a private
/// executor and may be awaited from GLib without entering a Tokio runtime.
#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}
impl Engine {
    /// Opens private account metadata without initiating consent or keyring I/O.
    /// Missing/invalid OAuth setup only disables sign-in; it never resets accounts.
    pub async fn open(config: EngineConfig) -> EngineResult<Self> {
        Self::open_with_client(config, None).await
    }
    async fn open_with_client(
        config: EngineConfig,
        client: Option<crate::providers::google::GoogleDriveClient>,
    ) -> EngineResult<Self> {
        let clouds = [
            crate::providers::dropbox::provider(),
            crate::providers::onedrive::provider(),
        ];
        Self::open_with_providers(config, client, clouds).await
    }
    async fn open_with_providers(
        config: EngineConfig,
        client: Option<crate::providers::google::GoogleDriveClient>,
        clouds: [crate::providers::cloud::CloudProvider; 2],
    ) -> EngineResult<Self> {
        if !config.data_directory.is_absolute()
            || config.application_id.trim().is_empty()
            || config
                .google_oauth_file
                .as_ref()
                .is_some_and(|p| !p.is_absolute())
        {
            return Err(EngineError::new(EngineErrorKind::InvalidConfiguration));
        }
        let synchronization_directory = synchronization::directory(&config.data_directory);
        let executor = Executor(Some(
            Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .map_err(|_| EngineError::new(EngineErrorKind::Internal))?,
        ));
        let initialized = executor
            .0
            .as_ref()
            .unwrap()
            .spawn(async move {
                let providers = Providers::built_in(
                    client.unwrap_or_default(),
                    config.google_oauth_file,
                    clouds,
                )
                .await;
                let ownership = Arc::new(ConnectionOwnership::default());
                let setup = AccountsConfig::new(
                    config.data_directory,
                    config.application_id,
                    ownership.clone(),
                )
                .with_providers(&providers);
                let accounts = tokio::task::spawn_blocking(move || Accounts::new(setup))
                    .await
                    .map_err(|_| EngineError::new(EngineErrorKind::Internal))??;
                let roster = accounts
                    .list(ListAccountsRequest { provider: None })?
                    .accounts;
                Ok::<_, EngineError>((accounts, providers, ownership, roster))
            })
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))??;
        let (accounts, providers, ownership, roster) = initialized;
        Ok(Self {
            inner: Arc::new(Inner {
                performance: tokio::sync::watch::channel(Default::default()).0,
                pause: tokio::sync::watch::channel(None).0,
                views: Arc::new(views::Views::new(roster)),
                executor,
                accounts,
                providers,
                ownership,
                attempts: Mutex::new(HashMap::new()),
                synchronization_directory,
                synchronizations: tokio::sync::Mutex::new(HashMap::new()),
                opening_roots: Mutex::new(HashMap::new()),
                #[cfg(test)]
                sources_enabled: true,
            }),
        })
    }
    fn runtime(&self) -> &Runtime {
        self.inner
            .executor
            .0
            .as_ref()
            .expect("executor is live while Engine is owned")
    }
    /// Lists metadata locally; no Google session, keyring or network is consulted.
    pub async fn list_accounts(
        &self,
        request: ListAccountsRequest,
    ) -> EngineResult<ListAccountsResult> {
        let accounts = self.inner.accounts.clone();
        self.runtime()
            .spawn_blocking(move || accounts.list(request).map_err(EngineError::from))
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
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
    /// Persists only the local display name. None clears it; failure preserves
    /// the previously saved value and is returned to the caller for draft handling.
    pub async fn update_account(
        &self,
        request: UpdateAccountRequest,
    ) -> EngineResult<UpdateAccountResult> {
        let accounts = self.inner.accounts.clone();
        self.runtime()
            .spawn_blocking(move || accounts.update(request).map_err(EngineError::from))
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
    }
}
#[cfg(test)]
mod tests;

#[cfg(test)]
mod live_initial_download_tests;

#[cfg(test)]
mod live_initial_upload_tests;

#[cfg(test)]
mod live_continuous_tests;

#[cfg(test)]
mod live_tree_tests;

#[cfg(test)]
mod live_conflict_tests;

#[cfg(test)]
mod live_projection_tests;

#[cfg(test)]
mod live_trash_tests;

#[cfg(test)]
mod live_acceptance_tests;

#[cfg(test)]
mod live_stage12_tests;

#[cfg(test)]
mod harness;

#[cfg(test)]
mod live_on_demand_tests;

#[cfg(test)]
mod benchmarks;

#[cfg(test)]
mod live_preferences_tests;
