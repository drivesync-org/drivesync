//! Connection-owned lifecycle and producer ingress; sessions never cross the public boundary.
use super::*;
use crate::{
    detectors::{ContextConfig, Detectors, PathRoot},
    models::SyncRootId,
    orchestrator::{self, OrchestratorConfig, OrchestratorHandle},
    synchronization::*,
};
use std::path::PathBuf;

fn initialization_error(stage: &str, mut error: EngineError) -> EngineError {
    error.message = format!("{stage}: {}", error.message);
    error
}

pub(super) struct Session {
    pub(super) detectors: Arc<Detectors>,
    views: Arc<super::views::Views>,
    pub(super) orchestrator: Arc<OrchestratorHandle>,
    sources: Option<crate::detectors::sources::SourceTasks>,
    writer: std::sync::Mutex<Option<Arc<super::scope::WriterLease>>>,
}
impl Session {
    /// Quiesces real producers for a captured-horizon fixture without stopping its auditor.
    #[cfg(test)]
    pub(super) async fn stop_sources_for_test(&self) {
        self.sources
            .as_ref()
            .expect("running fixture sources")
            .stop()
            .await;
    }

    /// Whether the session still excludes others from its local root.
    fn holds_root(&self) -> bool {
        self.writer.lock().unwrap().is_some()
    }

    pub(super) async fn stop(&self) -> SynchronizationStatus {
        if let Some(sources) = &self.sources {
            // Close execution admission immediately, even if credential refresh or a blocking
            // source read must still finish before disconnect can remove the account.
            let (_, status) = tokio::join!(sources.stop(), self.orchestrator.stop());
            self.views.final_root(&self.orchestrator);
            self.writer.lock().unwrap().take();
            status
        } else {
            let status = self.orchestrator.stop().await;
            self.views.final_root(&self.orchestrator);
            self.writer.lock().unwrap().take();
            status
        }
    }
}
/// The session of one account, which cannot start, stop or be removed while this is held.
pub(super) struct SettledSession {
    session: Arc<Session>,
    _transition: tokio::sync::OwnedMutexGuard<()>,
}
impl std::ops::Deref for SettledSession {
    type Target = Session;
    fn deref(&self) -> &Session {
        &self.session
    }
}
/// Excludes other accounts from the root of a session that is still opening.
struct OpeningRoot {
    inner: Arc<Inner>,
    account: AccountId,
}
impl Drop for OpeningRoot {
    fn drop(&mut self) {
        self.inner
            .opening_roots
            .lock()
            .unwrap()
            .remove(&self.account);
    }
}
impl Inner {
    /// Waits for the account's own transition, never for the one of another account.
    pub(super) async fn session(&self, account: &AccountId) -> Option<SettledSession> {
        let transition = self.ownership.account(account).transition.clone();
        let _transition = transition.lock_owned().await;
        let session = self.synchronizations.lock().await.get(account).cloned()?;
        Some(SettledSession {
            session,
            _transition,
        })
    }

    /// The session whose local root holds `path`, with the path relative to it. A running one
    /// answers at once; otherwise only the accounts that may hold the path are waited for.
    pub(super) async fn session_at(
        &self,
        path: &std::path::Path,
    ) -> Option<(AccountId, PathBuf, Arc<Session>)> {
        let within = |account: &AccountId, session: &Arc<Session>| {
            path.strip_prefix(&session.orchestrator.config().roots.local_root)
                .ok()
                .map(|relative| (account.clone(), relative.to_owned(), session.clone()))
        };
        let candidates = {
            let sessions = self.synchronizations.lock().await;
            let (running, stopped): (Vec<_>, Vec<_>) = sessions
                .iter()
                .filter_map(|(account, session)| within(account, session))
                .partition(|(_, _, session)| !session.orchestrator.stopping());
            if let Some(found) = running.into_iter().next() {
                return Some(found);
            }
            let opening = self.opening_roots.lock().unwrap();
            opening
                .iter()
                .filter(|(_, root)| path.starts_with(root))
                .map(|(account, _)| account.clone())
                .chain(stopped.into_iter().map(|(account, _, _)| account))
                .collect::<std::collections::BTreeSet<_>>()
        };
        let mut stopped = None;
        for account in candidates {
            let Some(settled) = self.session(&account).await else {
                continue;
            };
            if let Some(found) = within(&account, &settled.session) {
                if !settled.orchestrator.stopping() {
                    return Some(found);
                }
                stopped.get_or_insert(found);
            }
        }
        stopped
    }

    /// Reserves the root for a session about to open. Active accounts cannot mutate
    /// overlapping local trees under independent plans.
    async fn reserve_root(
        self: &Arc<Self>,
        account: &AccountId,
        root: &std::path::Path,
    ) -> EngineResult<OpeningRoot> {
        let overlaps = |other: &std::path::Path| root.starts_with(other) || other.starts_with(root);
        let sessions = self.synchronizations.lock().await;
        let mut opening = self.opening_roots.lock().unwrap();
        if sessions.iter().any(|(other, session)| {
            other != account
                && session.holds_root()
                && overlaps(&session.orchestrator.config().roots.local_root)
        }) || opening.values().any(|other| overlaps(other))
        {
            return Err(error(SynchronizationErrorKind::RootInUse));
        }
        opening.insert(account.clone(), root.to_owned());
        Ok(OpeningRoot {
            inner: self.clone(),
            account: account.clone(),
        })
    }

    /// Stops and forgets the account's session, which keeps its root until it has drained.
    /// Requires the account's transition.
    async fn retire(&self, account: &AccountId) {
        let previous = self.synchronizations.lock().await.get(account).cloned();
        if let Some(previous) = previous {
            previous.stop().await;
            self.synchronizations.lock().await.remove(account);
        }
    }
}
/// Observes an account across worker creation, replacement and shutdown.
pub struct SynchronizationMonitor {
    inner: Arc<Inner>,
    stopped: SynchronizationStatus,
    lifecycle: tokio::sync::watch::Receiver<Option<EngineError>>,
    worker: Option<SynchronizationSubscription>,
    revision: u64,
}
impl SynchronizationMonitor {
    /// Local revision of the worker binding observed by this monitor.
    pub fn binding_revision(&self) -> u64 {
        self.revision
    }

    fn binding_changed(&mut self) {
        self.worker = None;
        self.revision = self.revision.wrapping_add(1);
    }

    /// Reads the current status, including a startup failure if the worker could not be opened.
    pub async fn current(&mut self) -> EngineResult<SynchronizationStatus> {
        let inner = self.inner.clone();
        let session = inner.session(&self.stopped.account_id).await;
        if self.lifecycle.has_changed().unwrap_or(false) {
            self.binding_changed();
        }
        if let Some(error) = self.lifecycle.borrow_and_update().clone() {
            return Err(error);
        }
        if self.worker.is_none() {
            self.worker = session.map(|session| session.orchestrator.subscribe());
        }
        Ok(self.worker.as_mut().map_or_else(
            || self.stopped.clone(),
            SynchronizationSubscription::current,
        ))
    }

    /// Waits for a worker status or a change in the account's worker binding.
    pub async fn changed(&mut self) {
        if let Some(worker) = &mut self.worker {
            tokio::select! {
                biased;
                _ = self.lifecycle.changed() => {
                    self.binding_changed();
                    return;
                }
                changed = worker.changed() => {
                    if changed.is_some() {
                        return;
                    }
                }
            }
        }
        if self.lifecycle.changed().await.is_ok() {
            self.binding_changed();
        }
    }
}
pub(super) fn error(kind: SynchronizationErrorKind) -> EngineError {
    EngineError::new(EngineErrorKind::Synchronization(kind))
}
pub(super) fn validate(request: &StartSynchronizationRequest) -> EngineResult<()> {
    if request.account_id.0.trim().is_empty()
        || request.remote_root_id.0.trim().is_empty()
        || !request.local_root.is_absolute()
        || request.local_root.components().any(|part| {
            matches!(
                part,
                std::path::Component::ParentDir | std::path::Component::CurDir
            ) || crate::projections::private_trash_name(part.as_os_str())
        })
    {
        return Err(error(SynchronizationErrorKind::InvalidConfiguration));
    }
    Ok(())
}
/// Stable scope identity includes opaque account and provider-root IDs, never a local path alone.
pub(super) fn root_id(request: &StartSynchronizationRequest) -> SyncRootId {
    SyncRootId::of_connection(
        &request.account_id,
        &request.remote_root_id,
        &request.local_root,
    )
}
/// The account once its access is not being saved. Renewing it for one folder makes the account
/// unavailable for a moment, which is no reason to refuse another folder that starts meanwhile.
/// It never waits for Accounts itself, whose removal may be waiting for the caller's lease.
fn settled_account(
    accounts: &crate::accounts::Accounts,
    id: &AccountId,
) -> EngineResult<crate::accounts::Account> {
    const PATIENCE: std::time::Duration = std::time::Duration::from_secs(10);
    let started = std::time::Instant::now();
    loop {
        let account = accounts
            .get(GetAccountRequest {
                account_id: id.clone(),
            })?
            .account;
        if account.state != AccountState::Unavailable || started.elapsed() >= PATIENCE {
            return Ok(account);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
/// Earlier connections proven to have used this folder with this Drive root. The scope of an
/// account that is still registered belongs to that account and is never one of them.
fn former_connections(
    accounts: &crate::accounts::Accounts,
    writer: &super::scope::WriterLease,
    storage: &std::path::Path,
    request: &StartSynchronizationRequest,
    provider: &crate::ProviderId,
) -> EngineResult<Option<Arc<crate::placeholder::FormerConnections>>> {
    let mut scopes = writer.proven_scopes(storage);
    if scopes.is_empty() {
        return Ok(None);
    }
    for account in accounts
        .list(crate::accounts::ListAccountsRequest { provider: None })?
        .accounts
    {
        for connection in [&request.account_id, &account.id] {
            scopes.remove(&SyncRootId::of_connection(
                connection,
                &request.remote_root_id,
                &request.local_root,
            ));
        }
    }
    // Otherwise the folder would still look synchronized after this connection leaves it.
    let _ = writer.retire(storage, &scopes);
    let former = crate::placeholder::FormerConnections::new(
        provider.clone(),
        request.remote_root_id.clone(),
        request.local_root.clone(),
        scopes,
    );
    Ok((!former.is_empty()).then(|| Arc::new(former)))
}
/// Separate sibling storage, never Accounts metadata, credentials, or an implicit migration.
pub(super) fn directory(accounts: &std::path::Path) -> PathBuf {
    let mut name = accounts.file_name().unwrap_or_default().to_os_string();
    name.push(".synchronization");
    accounts.with_file_name(name)
}
/// Connection-owned composition of independently published root views.
#[derive(Clone)]
pub(crate) struct SynchronizationSnapshots {
    pub(crate) accounts: std::collections::BTreeMap<AccountId, AccountSnapshot>,
}

#[derive(Clone)]
pub(crate) struct AccountSnapshot {
    // A connection currently permits one synchronization root per account.
    pub(crate) root: Arc<orchestrator::consolidation::RootSnapshot>,
}

impl Engine {
    #[cfg(test)]
    pub(crate) async fn synchronization_snapshots(&self) -> SynchronizationSnapshots {
        self.inner.views.inputs()
    }

    /// Current Engine-wide performance parameters.
    pub fn performance(&self) -> PerformanceSettings {
        *self.inner.performance.borrow()
    }

    /// Replaces Engine-wide performance parameters for running and future sessions,
    /// without restarting them. Invalid values are rejected and change nothing.
    pub fn set_performance(&self, settings: PerformanceSettings) -> EngineResult<()> {
        if !settings.is_valid() {
            return Err(error(SynchronizationErrorKind::InvalidConfiguration));
        }
        self.inner
            .providers
            .set_transfer_limits(settings.download_limit, settings.upload_limit);
        self.inner.performance.send_if_modified(|current| {
            let changed = *current != settings;
            *current = settings;
            changed
        });
        Ok(())
    }

    /// Current automatic pause, if any.
    pub fn automatic_pause(&self) -> Option<AutomaticPause> {
        *self.inner.pause.borrow()
    }

    /// Suspends or resumes automatic synchronization in every session, including
    /// sessions started later. Pending work and session state are preserved.
    pub fn set_automatic_pause(&self, pause: Option<AutomaticPause>) {
        self.inner.pause.send_if_modified(|current| {
            let changed = *current != pause;
            *current = pause;
            changed
        });
    }
}

impl Connections {
    pub(super) async fn start_synchronization(
        &self,
        request: StartSynchronizationRequest,
    ) -> EngineResult<SynchronizationStatus> {
        self.start_scope(
            request,
            false,
            false,
            false,
            SynchronizationPreferences {
                confirm_deletions: false,
                ..Default::default()
            },
        )
        .await
    }

    pub(super) async fn configure_synchronization(
        &self,
        request: StartSynchronizationRequest,
    ) -> EngineResult<SynchronizationStatus> {
        self.configure_synchronization_with_preferences(
            request,
            SynchronizationPreferences::default(),
        )
        .await
    }

    pub(super) fn monitor_synchronization(&self, account_id: AccountId) -> SynchronizationMonitor {
        SynchronizationMonitor {
            inner: self.inner.clone(),
            lifecycle: self
                .inner
                .ownership
                .account(&account_id)
                .synchronization_changed
                .subscribe(),
            stopped: SynchronizationStatus::new(account_id, SynchronizationState::Stopped),
            worker: None,
            revision: 0,
        }
    }

    pub(super) async fn start_synchronization_with_initial_association(
        &self,
        request: StartSynchronizationRequest,
    ) -> EngineResult<SynchronizationStatus> {
        self.start_scope(
            request,
            true,
            false,
            false,
            SynchronizationPreferences {
                confirm_deletions: false,
                ..Default::default()
            },
        )
        .await
    }

    pub(super) async fn start_synchronization_with_trash_propagation(
        &self,
        request: StartSynchronizationRequest,
    ) -> EngineResult<SynchronizationStatus> {
        self.start_scope(
            request,
            false,
            true,
            false,
            SynchronizationPreferences {
                confirm_deletions: false,
                ..Default::default()
            },
        )
        .await
    }

    pub(super) async fn configure_synchronization_with_preferences(
        &self,
        request: StartSynchronizationRequest,
        preferences: SynchronizationPreferences,
    ) -> EngineResult<SynchronizationStatus> {
        self.start_scope(
            request,
            true,
            preferences.propagate_deletions,
            true,
            preferences,
        )
        .await
    }

    async fn start_scope(
        &self,
        request: StartSynchronizationRequest,
        initial_association_authorized: bool,
        trash_propagation_authorized: bool,
        replace_scope: bool,
        preferences: SynchronizationPreferences,
    ) -> EngineResult<SynchronizationStatus> {
        if !replace_scope {
            validate(&request)?;
        }
        let inner = self.inner.clone();
        self.runtime()
            .spawn(async move {
                let changes = inner.ownership.account(&request.account_id);
                let _transition = changes.transition.lock().await;
                let requested_id = request.account_id.clone();
                let requested_root = request.local_root.clone();
                let result = async {
                    let current = inner
                        .synchronizations
                        .lock()
                        .await
                        .get(&request.account_id)
                        .cloned();
                    if let Some(session) = current {
                        if !session.orchestrator.is_finished() {
                            if {
                                let old = &session.orchestrator.config().roots;
                                old.account_id == request.account_id
                                    && old.local_root == request.local_root
                                    && old.remote_root_id == request.remote_root_id
                            } && session.orchestrator.config().preferences == preferences
                                && (replace_scope
                                    || ((session
                                        .orchestrator
                                        .config()
                                        .initial_association_authorized
                                        == initial_association_authorized
                                        || session.orchestrator.config().former.is_some())
                                        && session
                                            .orchestrator
                                            .config()
                                            .trash_propagation_authorized
                                            == trash_propagation_authorized))
                            {
                                session.detectors.set_on_demand(request.on_demand);
                                session.orchestrator.set_on_demand(request.on_demand);
                                return Ok(session.orchestrator.status());
                            }
                            if !replace_scope {
                                return Err(error(SynchronizationErrorKind::AlreadyRunning));
                            }
                        }
                    }
                    if replace_scope {
                        inner.retire(&request.account_id).await;
                        validate(&request)?;
                    }
                    // Released only after the session is in the map, which then holds the root.
                    let _root = inner
                        .reserve_root(&request.account_id, &request.local_root)
                        .await?;
                    inner.retire(&request.account_id).await;
                    let ownership = changes.gate.clone();
                    let _lease = ownership.clone().read_owned().await;
                    let accounts = inner.accounts.clone();
                    let providers = inner.providers.clone();
                    let directory = inner.synchronization_directory.clone();
                    let id = request.account_id.clone();
                    let source_accounts = accounts.clone();
                    let source_providers = providers.clone();
                    let source_ownership = ownership.clone();
                    let inventory_activities =
                        crate::inventory::ActivityInbox::new(crate::inventory::ActivityScope {
                            account: request.account_id.clone(),
                            root: Some(root_id(&request)),
                        });
                    #[cfg(test)]
                    let sources_enabled = inner.sources_enabled;
                    #[cfg(not(test))]
                    let sources_enabled = true;
                    let views = inner.views.clone();
                    let performance = inner.performance.subscribe();
                    let pause = inner.pause.subscribe();
                    let selected = inner.manager.selected(&request.account_id);
                    let neighbors = selected
                        .as_ref()
                        .map(|selected| selected.neighbors(&request.account_id));
                    let mut session = tokio::task::spawn_blocking(move || {
                        let _timing = crate::performance::Sample::begin("session_restore");
                        let account = settled_account(&accounts, &request.account_id)?;
                        if account.state != AccountState::Connected {
                            return Err(error(SynchronizationErrorKind::AccountUnavailable));
                        }
                        let own_lease = Default::default();
                        let writer = Arc::new(
                            super::scope::WriterLease::acquire_shared(
                                &request.local_root,
                                &account.provider.0,
                                &account.provider_user_id,
                                selected
                                    .as_ref()
                                    .map_or(&own_lease, |account| &account.lease),
                            )
                            .map_err(|error| {
                                initialization_error("Acquire root writer lease", error)
                            })?,
                        );
                        let scope = root_id(&request);
                        let inventory = crate::inventory::Inventory::open_observed(
                            crate::inventory::InventoryConfig {
                                directory: directory.clone(),
                                account_id: request.account_id.clone(),
                            },
                            inventory_activities.clone(),
                            crate::inventory::ActivityOrigin::Initialization,
                        )
                        .map_err(|_| {
                            initialization_error(
                                "Open account Inventory",
                                error(SynchronizationErrorKind::InventoryUnavailable),
                            )
                        })?;
                        // Every record is still read, so a damaged one refuses the scope,
                        // but only one is held at a time.
                        let mut has_inventory = false;
                        inventory
                            .visit_with_context(
                                crate::inventory::models::InventoryScopeQuery {
                                    account_id: request.account_id.clone(),
                                    sync_root_id: scope.clone(),
                                },
                                None,
                                |_| has_inventory = true,
                            )
                            .map_err(|_| {
                                initialization_error(
                                    "Enumerate admitted scope Inventory",
                                    error(SynchronizationErrorKind::InventoryUnavailable),
                                )
                            })?;
                        writer
                            .bind(&directory, &scope, has_inventory)
                            .map_err(|error| {
                                initialization_error("Verify persistent root binding", error)
                            })?;
                        crate::performance::event(
                            "persistent_root_admitted",
                            writer.has_document_portal_identity(),
                        );
                        // Persistent admission, not device numbering across boots, proves the root.
                        inventory
                            .rebind_admitted_scope(
                                &scope,
                                &writer.identity,
                                writer.has_document_portal_identity(),
                            )
                            .map_err(|_| {
                                initialization_error(
                                    "Refresh admitted Inventory scope identity",
                                    error(SynchronizationErrorKind::InventoryUnavailable),
                                )
                            })?;
                        let former = former_connections(
                            &accounts,
                            &writer,
                            &directory,
                            &request,
                            &account.provider,
                        )?;
                        // Matching replicas of the same root were already one item for the
                        // former connection, so its folders and equal files pair again.
                        let initial_association_authorized =
                            initial_association_authorized || former.is_some();
                        // Read after the scope was rebound, since folders are known by identity.
                        let hidden = (!preferences.sync_hidden_folders)
                            .then(|| {
                                let records = crate::inventory::Inventory::open(
                                    crate::inventory::InventoryConfig {
                                        directory: directory.clone(),
                                        account_id: request.account_id.clone(),
                                    },
                                )
                                .map_err(|_| crate::hidden::Unavailable)?;
                                let scope = crate::inventory::models::InventoryScopeQuery {
                                    account_id: request.account_id.clone(),
                                    sync_root_id: scope.clone(),
                                };
                                crate::hidden::HiddenFolders::open(records, scope).map(Arc::new)
                            })
                            .transpose()
                            .map_err(|_| {
                                initialization_error(
                                    "Read the records of hidden folders",
                                    error(SynchronizationErrorKind::InventoryUnavailable),
                                )
                            })?;
                        let config = OrchestratorConfig {
                            verified_portal_root: writer.has_document_portal_identity(),
                            preferences,
                            expected_root_identity: Some(writer.identity.clone()),
                            initial_association_authorized,
                            former: former.clone(),
                            hidden: hidden.clone(),
                            trash_propagation_authorized,
                            sync_root_id: root_id(&request),
                            roots: request,
                            provider_id: account.provider,
                        };
                        let detectors = Detectors::open(ContextConfig {
                            verified_portal_root: config.verified_portal_root,
                            on_demand: config.roots.on_demand,
                            inventory_directory: directory.clone(),
                            inventory_activity: Some(inventory_activities.clone()),
                            account_id: config.roots.account_id.clone(),
                            provider_id: config.provider_id.clone(),
                            sync_root_id: config.sync_root_id.clone(),
                            local_root: PathRoot(config.roots.local_root.clone()),
                            remote_root_id: config.roots.remote_root_id.clone(),
                            local_root_available: true,
                            remote_available: false,
                            initial_association_authorized,
                            former,
                            hidden,
                            trash_propagation_authorized,
                        })
                        .map_err(|_| {
                            initialization_error(
                                "Open Detectors",
                                error(SynchronizationErrorKind::InventoryUnavailable),
                            )
                        })?;
                        if selected.is_some() {
                            detectors.pair_present_files();
                        }
                        let orchestrator = orchestrator::open(
                            config,
                            directory,
                            accounts,
                            providers,
                            ownership,
                            writer.clone(),
                            orchestrator::SessionChannels {
                                detectors: detectors.activity_inbox(),
                                inventory: inventory_activities,
                                performance,
                                pause,
                            },
                        )
                        .map_err(|kind| {
                            initialization_error(
                                "Open synchronization worker and initial scope",
                                error(kind),
                            )
                        })?;
                        Ok::<_, EngineError>(Session {
                            detectors: Arc::new(detectors),
                            views,
                            orchestrator: Arc::new(orchestrator),
                            sources: None,
                            writer: std::sync::Mutex::new(Some(writer)),
                        })
                    })
                    .await
                    .map_err(|_| EngineError::new(EngineErrorKind::Internal))??;
                    session
                        .orchestrator
                        .coordinator
                        .horizon
                        .set(session.detectors.horizon())
                        .expect("new synchronization session");
                    if let Some(neighbors) = neighbors {
                        let _ = session.orchestrator.consent.neighbors.set(neighbors);
                    }
                    session
                        .orchestrator
                        .attach_auditor(session.detectors.clone())
                        .await;
                    if sources_enabled {
                        session.sources = Some(crate::detectors::sources::start(
                            session.orchestrator.config().clone(),
                            session.detectors.clone(),
                            session.orchestrator.clone(),
                            source_accounts,
                            source_providers,
                            source_ownership,
                        ));
                    }
                    let status = session.orchestrator.status();
                    inner.views.bind(&session.orchestrator);
                    inner
                        .synchronizations
                        .lock()
                        .await
                        .insert(id, Arc::new(session));
                    changes.synchronization_changed.send_replace(None);
                    Ok(status)
                }
                .await;
                if let Err(error) = &result {
                    if !inner
                        .synchronizations
                        .lock()
                        .await
                        .contains_key(&requested_id)
                    {
                        inner.views.failed(&requested_id, error, &requested_root);
                    }
                }
                if replace_scope {
                    if let Err(error) = &result {
                        changes
                            .synchronization_changed
                            .send_replace(Some(error.clone()));
                    }
                }
                result
            })
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
    }
    pub(super) async fn stop_synchronization(
        &self,
        account_id: AccountId,
    ) -> EngineResult<SynchronizationStatus> {
        let inner = self.inner.clone();
        self.runtime()
            .spawn(async move {
                let session = inner.session(&account_id).await;
                Ok(match session {
                    Some(session) => session.stop().await,
                    None => SynchronizationStatus::new(account_id, SynchronizationState::Stopped),
                })
            })
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
    }
    pub(super) async fn synchronization_audit(
        &self,
        account_id: AccountId,
    ) -> EngineResult<SynchronizationAudit> {
        let requested = std::time::Instant::now();
        let worker = {
            let session = self.inner.session(&account_id).await;
            session
                .filter(|s| !s.orchestrator.stopping())
                .ok_or_else(|| error(SynchronizationErrorKind::NotStarted))?
                .orchestrator
                .clone()
        };
        self.runtime()
            .spawn(async move { worker.audit(requested).await })
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
    }

    pub(super) async fn retry_verification(&self, account_id: AccountId) -> EngineResult<()> {
        let worker = {
            let session = self.inner.session(&account_id).await;
            session
                .filter(|s| !s.orchestrator.stopping())
                .ok_or_else(|| error(SynchronizationErrorKind::NotStarted))?
                .orchestrator
                .clone()
        };
        self.runtime()
            .spawn(async move { worker.retry_verification().await.map_err(error) })
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
    }

    pub(super) async fn compare_again(
        &self,
        account_id: AccountId,
        item: crate::SynchronizationItem,
    ) -> EngineResult<()> {
        let worker = {
            let session = self.inner.session(&account_id).await;
            session
                .filter(|s| !s.orchestrator.stopping())
                .ok_or_else(|| error(SynchronizationErrorKind::NotStarted))?
                .orchestrator
                .clone()
        };
        self.runtime()
            .spawn(async move { worker.compare_again(item).await.map_err(error) })
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
    }

    pub(super) async fn dismiss_problem(
        &self,
        account_id: AccountId,
        item: crate::SynchronizationItem,
    ) -> EngineResult<bool> {
        let worker = {
            let session = self.inner.session(&account_id).await;
            session
                .filter(|s| !s.orchestrator.stopping())
                .ok_or_else(|| error(SynchronizationErrorKind::NotStarted))?
                .orchestrator
                .clone()
        };
        self.runtime()
            .spawn(async move { worker.dismiss(item).await.map_err(error) })
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
    }

    pub(super) async fn recent_synchronization_activity(
        &self,
        account_id: AccountId,
        limit: usize,
    ) -> EngineResult<Vec<RecentActivity>> {
        use crate::inventory::{models::InventoryScopeQuery, Inventory, InventoryConfig};

        let sync_root_id = {
            let session = self.inner.session(&account_id).await;
            session
                .ok_or_else(|| error(SynchronizationErrorKind::NotStarted))?
                .orchestrator
                .config()
                .sync_root_id
                .clone()
        };
        let directory = self.inner.synchronization_directory.clone();
        self.runtime()
            .spawn_blocking(move || {
                let unavailable = || error(SynchronizationErrorKind::InventoryUnavailable);
                let inventory = Inventory::open(InventoryConfig {
                    directory,
                    account_id: account_id.clone(),
                })
                .map_err(|_| unavailable())?;
                Ok(inventory
                    .recent_activity(
                        InventoryScopeQuery {
                            account_id,
                            sync_root_id,
                        },
                        limit,
                    )
                    .map_err(|_| unavailable())?
                    .into_iter()
                    .filter_map(recent_activity)
                    .collect())
            })
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
    }

    pub(super) async fn synchronization_status(
        &self,
        account_id: AccountId,
    ) -> EngineResult<SynchronizationStatus> {
        let session = self.inner.session(&account_id).await;
        Ok(session.map(|s| s.orchestrator.status()).unwrap_or_else(|| {
            SynchronizationStatus::new(account_id, SynchronizationState::Stopped)
        }))
    }
    pub(super) async fn subscribe_synchronization(
        &self,
        account_id: AccountId,
    ) -> EngineResult<SynchronizationSubscription> {
        let session = self.inner.session(&account_id).await;
        session
            .map(|session| session.orchestrator.subscribe())
            .ok_or_else(|| error(SynchronizationErrorKind::NotStarted))
    }
}

impl Engine {
    /// Normalized Observation ingress for Engine-owned integrations. Raw File/Decision/Operation
    /// values are never exposed as application commands or synthesized around an incomplete Context.
    #[allow(dead_code)] // Preserves normalized ingress for Engine-owned integrations.
    pub(crate) async fn observe(
        &self,
        account_id: AccountId,
        observation: Observation,
    ) -> EngineResult<()> {
        let inner = self.inner.clone();
        self.runtime()
            .spawn(async move {
                let (detectors, orchestrator) = {
                    let session = inner
                        .session(&account_id)
                        .await
                        .ok_or_else(|| error(SynchronizationErrorKind::NotStarted))?;
                    (session.detectors.clone(), session.orchestrator.clone())
                };
                let files = detectors
                    .contextualize_batch(observation, crate::detectors::Owed::Everything, None)
                    .await
                    .map_err(|_| error(SynchronizationErrorKind::InvalidObservation))?;
                for file in files.files {
                    orchestrator
                        .submit_correlated(file, None)
                        .await
                        .map_err(error)?;
                }
                Ok(())
            })
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
    }
}

use crate::detectors::Observation;

fn recent_activity(
    activity: crate::inventory::models::ConfirmedActivity,
) -> Option<RecentActivity> {
    use crate::inventory::models::OperationAction as Action;
    use RecentActivityKind as Kind;

    let kind = match activity.action {
        Action::Upload => Kind::Upload,
        Action::Materialize => Kind::Materialize,
        Action::Download => Kind::Download,
        Action::UpdateLocalContent | Action::UpdateRemoteContent => Kind::Update,
        Action::RenameLocal | Action::RenameRemote => Kind::Rename,
        Action::MoveLocal | Action::MoveRemote => Kind::Move,
        Action::RemoveLocal | Action::TrashRemote => Kind::Trash,
        Action::RestoreRemote => Kind::Update,
        Action::CreateLocalDirectory | Action::CreateRemoteDirectory => Kind::CreateFolder,
        Action::CreateLocalShortcut | Action::CreatePlaceholder => Kind::ProjectShortcut,
        Action::RegisterIdentity | Action::Adopt | Action::ConfirmBaseline => return None,
    };
    Some(RecentActivity {
        kind,
        name: activity.name,
        size: activity.size,
        confirmed_at: activity.confirmed_at,
    })
}
