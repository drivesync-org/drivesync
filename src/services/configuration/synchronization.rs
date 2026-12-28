//! Applies saved roots through the public Engine API.
use super::{load, Configuration, Start};
use adw::gtk::gio;
use drivesync_engine::{
    Account, EngineErrorKind, SelectedFolder, SelectedFoldersRequest, StartSynchronizationRequest,
    SynchronizationErrorKind,
};
use gettextrs::gettext;
use gio::prelude::*;
use std::future::Future;
use std::{cell::RefCell, collections::HashMap, rc::Rc};

#[derive(Default)]
struct RecoveryState {
    next_id: u64,
    tasks: HashMap<drivesync_engine::AccountId, RecoveryEntry>,
}

struct RecoveryEntry {
    id: u64,
    handle: Option<adw::gtk::glib::JoinHandle<()>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RecoveryTicket(u64);

struct RecoveryTaskGuard {
    coordinator: RecoveryCoordinator,
    account_id: drivesync_engine::AccountId,
    ticket: RecoveryTicket,
}

#[derive(Clone)]
struct RecoveryCoordinator(Rc<RefCell<RecoveryState>>);

thread_local! {
    /// One replaceable recovery task per account, owned by the GTK main context.
    static RECOVERY_TASKS: RecoveryCoordinator = RecoveryCoordinator::default();
}

impl Default for RecoveryCoordinator {
    fn default() -> Self {
        Self(Rc::new(RefCell::new(RecoveryState::default())))
    }
}

impl RecoveryCoordinator {
    fn spawn<F, Fut>(&self, account_id: drivesync_engine::AccountId, build: F) -> RecoveryTicket
    where
        F: FnOnce(RecoveryTicket, Self) -> Fut,
        Fut: Future<Output = ()> + 'static,
    {
        let (ticket, previous) = {
            let mut state = self.0.borrow_mut();
            let previous = state
                .tasks
                .remove(&account_id)
                .and_then(|entry| entry.handle);
            state.next_id = state.next_id.wrapping_add(1).max(1);
            let ticket = RecoveryTicket(state.next_id);
            state.tasks.insert(
                account_id.clone(),
                RecoveryEntry {
                    id: ticket.0,
                    handle: None,
                },
            );
            (ticket, previous)
        };
        // Dropping/cancelling GLib work can run destructors; never do that while the
        // RefCell is mutably borrowed, since task guards call finish() from Drop.
        if let Some(previous) = previous {
            previous.abort();
        }
        let handle = adw::gtk::glib::spawn_future_local(build(ticket, self.clone()));
        let mut state = self.0.borrow_mut();
        if let Some(entry) = state
            .tasks
            .get_mut(&account_id)
            .filter(|entry| entry.id == ticket.0)
        {
            entry.handle = Some(handle);
        } else {
            drop(state);
            handle.abort();
        }
        ticket
    }

    fn finish(&self, account_id: &drivesync_engine::AccountId, ticket: RecoveryTicket) {
        let removed = {
            let mut state = self.0.borrow_mut();
            if state
                .tasks
                .get(account_id)
                .is_some_and(|entry| entry.id == ticket.0)
            {
                state.tasks.remove(account_id)
            } else {
                None
            }
        };
        drop(removed);
    }

    fn is_current(&self, account_id: &drivesync_engine::AccountId, ticket: RecoveryTicket) -> bool {
        self.0
            .borrow()
            .tasks
            .get(account_id)
            .is_some_and(|entry| entry.id == ticket.0)
    }
}

impl Drop for RecoveryTaskGuard {
    fn drop(&mut self) {
        self.coordinator.finish(&self.account_id, self.ticket);
    }
}
pub(super) fn request(config: &Configuration) -> Option<StartSynchronizationRequest> {
    Some(StartSynchronizationRequest {
        on_demand: config.on_demand,
        account_id: config.account_id.clone(),
        local_root: gio::File::for_uri(&config.local_uri).path()?,
        remote_root_id: drivesync_engine::models::RemoteId(config.remote_id.clone()),
    })
}

/// Hands the saved folders to the Engine. Selected folders start apart, so the ones that could
/// not are told by the first of them, and the others go on.
async fn configure(
    engine: &crate::client::EngineClient,
    config: &Configuration,
) -> Result<(), Failure> {
    let unavailable = || Failure {
        started: false,
        folder: None,
        error: None,
    };
    if config.folders.is_empty() {
        let request = request(config).ok_or_else(unavailable)?;
        return engine
            .configure_synchronization_with_preferences(request, config.preferences)
            .await
            .map(|_| ())
            .map_err(|error| Failure {
                started: false,
                folder: None,
                error: Some(error),
            });
    }
    let request = selected_request(config).ok_or_else(unavailable)?;
    let result = engine
        .configure_selected_folders(request, config.preferences)
        .await
        .map_err(|error| Failure {
            started: false,
            folder: None,
            error: Some(error),
        })?;
    let started = result.failures.len() < config.folders.len();
    // A passing failure is tried again anyway, so the one that needs the user is told first.
    let failure = result
        .failures
        .into_iter()
        .min_by_key(|failure| recoverable_start_error(&failure.error));
    match failure {
        None => Ok(()),
        Some(failure) => Err(Failure {
            started,
            folder: Some(failure.name),
            error: Some(failure.error),
        }),
    }
}

struct Failure {
    /// Whether another folder of the account is synchronizing.
    started: bool,
    folder: Option<String>,
    /// Absent when the saved local folder has no path to hand over.
    error: Option<drivesync_engine::EngineError>,
}

impl Failure {
    fn start(&self) -> Start {
        let Some(error) = &self.error else {
            return Start::Blocked(gettext(
                "The selected folder is unavailable. Choose another folder.",
            ));
        };
        match (start_failure(error), &self.folder) {
            (Start::Blocked(cause), Some(folder)) => Start::Blocked(format!("{folder}: {cause}")),
            (start, _) => start,
        }
    }

    fn recoverable(&self) -> bool {
        self.error.as_ref().is_some_and(recoverable_start_error)
    }
}

pub(super) fn selected_request(config: &Configuration) -> Option<SelectedFoldersRequest> {
    Some(SelectedFoldersRequest {
        account_id: config.account_id.clone(),
        local_root: gio::File::for_uri(&config.local_uri).path()?,
        on_demand: config.on_demand,
        folders: config
            .folders
            .iter()
            .zip(config.pairs())
            .map(|(folder, pair)| {
                Some(SelectedFolder {
                    id: folder.id.clone(),
                    name: folder.name.clone(),
                    local_root: gio::File::for_uri(&pair.local_uri).path()?,
                    remote_root_id: drivesync_engine::models::RemoteId(folder.remote_id.clone()),
                })
            })
            .collect::<Option<_>>()?,
    })
}

/// The same choices with the paths that the sandbox sees now. A selected folder that cannot be
/// reached keeps its saved path, so that it fails alone. Only when none can be reached there is
/// nothing to hand over.
pub(super) async fn reachable(
    mut config: Configuration,
) -> Result<Configuration, adw::gtk::glib::Error> {
    use crate::services::local_folder::operational_uri;
    let mut reached = config.folders.is_empty();
    let mut failure = None;
    for local in config.folders.iter_mut().filter_map(|f| f.local.as_mut()) {
        match operational_uri(&local.uri).await {
            Ok(uri) => {
                local.uri = uri;
                reached = true;
            }
            Err(error) => failure = Some(error),
        }
    }
    if config.uses_account_folder() {
        match operational_uri(&config.local_uri).await {
            Ok(uri) => {
                config.local_uri = uri;
                failure = None;
            }
            Err(error) if config.folders.is_empty() => return Err(error),
            Err(error) => failure = failure.or(Some(error)),
        }
    }
    match failure {
        Some(error) if !reached => Err(error),
        _ => Ok(config),
    }
}

/// Tells file managers which folders are synchronized. Returns whether all of them could be
/// told.
fn publish(engine: &crate::client::EngineClient, config: &Configuration) -> bool {
    use crate::services::local_folder::native_path;
    if config.folders.is_empty() {
        let native = native_path(&config.local_uri);
        engine.publish_root(&config.account_id, native.as_deref(), &[]);
        return native.is_some();
    }
    let folders: Vec<_> = config
        .folders
        .iter()
        .zip(config.pairs())
        .filter_map(|(folder, pair)| Some((folder.name.clone(), native_path(&pair.local_uri)?)))
        .collect();
    engine.publish_root(&config.account_id, None, &folders);
    folders.len() == config.folders.len()
}

/// Hands completed account scopes to the Engine during application startup.
pub(crate) async fn restore_synchronization(
    engine: &crate::client::EngineClient,
    accounts: &[Account],
) {
    for account in accounts {
        match load(&account.id).await {
            Ok(Some(config)) => {
                let Ok(config) = reachable(config).await else {
                    // A missing portal grant is an unavailable root, never an empty tree.
                    retry_restoration(engine.clone(), account.id.clone());
                    continue;
                };
                let _ = super::write(&super::storage::file_of(&config), &config).await;
                apply_synchronization(engine, &config).await;
            }
            Ok(None) => {}
            Err(error) if error.matches(gio::IOErrorEnum::InvalidData) => {}
            Err(_) => retry_restoration(engine.clone(), account.id.clone()),
        }
    }
}

pub(super) async fn apply_synchronization(
    engine: &crate::client::EngineClient,
    config: &Configuration,
) -> Start {
    // The saved URI resolves to the sandbox-visible document-portal path when applicable.
    let failure = configure(engine, config).await.err();
    let started = failure.as_ref().is_none_or(|failure| failure.started);
    if started && !publish(engine, config) && failure.is_none() {
        retry_native_publication(engine.clone(), config.account_id.clone());
    }
    match failure {
        None => Start::Started,
        Some(failure) => {
            if failure.error.is_some() {
                retry_restoration(engine.clone(), config.account_id.clone());
            }
            failure.start()
        }
    }
}

/// Folder problems are also retried, since a folder or another synchronization may leave the
/// way, but only the user can choose another one.
pub(super) fn start_failure(error: &drivesync_engine::EngineError) -> Start {
    if error.retryable
        || error.kind
            == EngineErrorKind::Synchronization(SynchronizationErrorKind::InventoryUnavailable)
    {
        Start::Retrying
    } else {
        Start::Blocked(crate::core::error_messages::engine_error(error))
    }
}

fn recoverable_start_error(error: &drivesync_engine::EngineError) -> bool {
    error.retryable
        || matches!(
            error.kind,
            EngineErrorKind::Synchronization(
                SynchronizationErrorKind::LocalRootUnavailable
                    | SynchronizationErrorKind::InventoryUnavailable
                    | SynchronizationErrorKind::RootInUse
            )
        )
}

fn retry_restoration(engine: crate::client::EngineClient, account_id: drivesync_engine::AccountId) {
    RECOVERY_TASKS.with(|coordinator| {
        coordinator.spawn(
            account_id.clone(),
            move |ticket, task_coordinator| async move {
                let _guard = RecoveryTaskGuard {
                    coordinator: task_coordinator.clone(),
                    account_id: account_id.clone(),
                    ticket,
                };
                for attempt in 0..12 {
                    if !task_coordinator.is_current(&account_id, ticket) {
                        break;
                    }
                    let delay = std::time::Duration::from_secs((2_u64 << attempt).min(30));
                    adw::gtk::glib::timeout_future(delay).await;
                    if !task_coordinator.is_current(&account_id, ticket) {
                        break;
                    }
                    let config = match load(&account_id).await {
                        Ok(Some(config)) => config,
                        Ok(None) => break,
                        Err(error) if error.matches(gio::IOErrorEnum::InvalidData) => break,
                        Err(_) => continue,
                    };
                    let config = match reachable(config).await {
                        Ok(config) => config,
                        Err(error) if error.matches(gio::IOErrorEnum::Failed) => continue,
                        // Revoked grants and missing directories require user repair;
                        // identity mismatches are rejected by Engine admission below.
                        Err(_) => break,
                    };
                    let _ = super::write(&super::storage::file_of(&config), &config).await;
                    if let Err(failure) = configure(&engine, &config).await {
                        if failure.recoverable() {
                            continue;
                        }
                        break;
                    }
                    // Starting publication replaces this ticket. Its guard cannot erase
                    // the new task because finalization is conditional on the ticket ID.
                    if !publish(&engine, &config) {
                        retry_native_publication(engine.clone(), account_id.clone());
                    }
                    break;
                }
            },
        );
    });
}

/// Retries only host-path metadata publication; an operational Engine session
/// must not be reconfigured because the desktop namespace is temporarily hidden.
fn retry_native_publication(
    engine: crate::client::EngineClient,
    account_id: drivesync_engine::AccountId,
) {
    RECOVERY_TASKS.with(|coordinator| {
        coordinator.spawn(
            account_id.clone(),
            move |ticket, task_coordinator| async move {
                let _guard = RecoveryTaskGuard {
                    coordinator: task_coordinator.clone(),
                    account_id: account_id.clone(),
                    ticket,
                };
                for attempt in 0..12 {
                    if !task_coordinator.is_current(&account_id, ticket) {
                        break;
                    }
                    let delay = std::time::Duration::from_secs((2_u64 << attempt).min(30));
                    adw::gtk::glib::timeout_future(delay).await;
                    if !task_coordinator.is_current(&account_id, ticket) {
                        break;
                    }
                    let config = match load(&account_id).await {
                        Ok(Some(config)) => config,
                        Ok(None) => break,
                        Err(error) if error.matches(gio::IOErrorEnum::InvalidData) => break,
                        Err(_) => continue,
                    };
                    if publish(&engine, &config) {
                        break;
                    }
                }
            },
        );
    });
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    use adw::gtk::glib::{self, MainContext};
    use std::cell::Cell;

    fn account(value: &str) -> drivesync_engine::AccountId {
        drivesync_engine::AccountId(value.into())
    }

    fn in_context(run: impl FnOnce(&MainContext)) {
        let context = MainContext::new();
        context.with_thread_default(|| run(&context)).unwrap();
    }

    fn drain(context: &MainContext) {
        context.block_on(glib::timeout_future(std::time::Duration::from_millis(10)));
    }

    #[test]
    fn first_task_is_registered_and_runs_in_glib_context() {
        in_context(|context| {
            let coordinator = RecoveryCoordinator::default();
            let account = account("first");
            let ran = Rc::new(Cell::new(false));
            let task_ran = ran.clone();
            let task_account = account.clone();
            let ticket =
                coordinator.spawn(account.clone(), move |ticket, coordinator| async move {
                    let _guard = RecoveryTaskGuard {
                        coordinator,
                        account_id: task_account,
                        ticket,
                    };
                    task_ran.set(true);
                });
            assert!(coordinator.is_current(&account, ticket));
            drain(context);
            assert!(
                ran.get(),
                "the future must execute on the GLib main context"
            );
            assert!(!coordinator.is_current(&account, ticket));
        });
    }

    #[test]
    fn replacement_cancels_previous_and_old_finalization_preserves_new_task() {
        in_context(|context| {
            let coordinator = RecoveryCoordinator::default();
            let account = account("replace");
            let old_ran = Rc::new(Cell::new(false));
            let old_cancelled = Rc::new(Cell::new(false));
            let new_ran = Rc::new(Cell::new(false));
            let old_task_ran = old_ran.clone();
            let old_task_cancelled = old_cancelled.clone();
            let old_account = account.clone();
            let old_ticket =
                coordinator.spawn(account.clone(), move |ticket, coordinator| async move {
                    let _guard = RecoveryTaskGuard {
                        coordinator,
                        account_id: old_account,
                        ticket,
                    };
                    old_task_ran.set(true);
                    struct OnDrop(Rc<Cell<bool>>);
                    impl Drop for OnDrop {
                        fn drop(&mut self) {
                            self.0.set(true);
                        }
                    }
                    let _cancelled = OnDrop(old_task_cancelled);
                    glib::timeout_future(std::time::Duration::from_secs(60)).await;
                });
            // Poll the old task until it is suspended in its GLib timeout.
            context.block_on(glib::timeout_future(std::time::Duration::from_millis(2)));
            assert!(old_ran.get());
            let new_task_ran = new_ran.clone();
            let new_account = account.clone();
            let new_ticket =
                coordinator.spawn(account.clone(), move |ticket, coordinator| async move {
                    let _guard = RecoveryTaskGuard {
                        coordinator,
                        account_id: new_account,
                        ticket,
                    };
                    new_task_ran.set(true);
                });
            assert_ne!(old_ticket, new_ticket);
            assert!(coordinator.is_current(&account, new_ticket));
            drain(context);
            assert!(
                old_cancelled.get(),
                "replacement aborts the suspended old future"
            );
            assert!(new_ran.get(), "the replacement must execute");
            assert!(!coordinator.is_current(&account, new_ticket));
        });
    }

    #[test]
    fn restoration_to_native_publication_replaces_the_slot_safely() {
        in_context(|context| {
            let coordinator = RecoveryCoordinator::default();
            let account = account("transition");
            let publication_ran = Rc::new(Cell::new(false));
            let first_coordinator = coordinator.clone();
            let publication = publication_ran.clone();
            let restoration_account = account.clone();
            let restoration =
                coordinator.spawn(account.clone(), move |ticket, coordinator| async move {
                    let _guard = RecoveryTaskGuard {
                        coordinator,
                        account_id: restoration_account.clone(),
                        ticket,
                    };
                    let publish_account = restoration_account.clone();
                    let publication_ticket = first_coordinator.spawn(
                        restoration_account.clone(),
                        move |next, coordinator| async move {
                            let _guard = RecoveryTaskGuard {
                                coordinator,
                                account_id: publish_account.clone(),
                                ticket: next,
                            };
                            publication.set(true);
                        },
                    );
                    assert!(first_coordinator.is_current(&restoration_account, publication_ticket));
                    // Replacing restoration cancels it; its Drop guard must leave this ticket intact.
                });
            assert!(coordinator.is_current(&account, restoration));
            drain(context);
            assert!(publication_ran.get());
            assert!(!coordinator.is_current(&account, restoration));
        });
    }

    #[test]
    fn different_accounts_keep_independent_tasks() {
        in_context(|context| {
            let coordinator = RecoveryCoordinator::default();
            let first = account("independent-a");
            let second = account("independent-b");
            let ran = Rc::new(Cell::new(0));
            for id in [first.clone(), second.clone()] {
                let ran = ran.clone();
                coordinator.spawn(id.clone(), move |ticket, coordinator| async move {
                    let _guard = RecoveryTaskGuard {
                        coordinator,
                        account_id: id.clone(),
                        ticket,
                    };
                    ran.set(ran.get() + 1);
                    glib::timeout_future(std::time::Duration::from_millis(2)).await;
                });
            }
            assert!(coordinator.is_current(&first, RecoveryTicket(1)));
            assert!(coordinator.is_current(&second, RecoveryTicket(2)));
            drain(context);
            assert_eq!(ran.get(), 2);
            assert!(!coordinator.is_current(&first, RecoveryTicket(1)));
            assert!(!coordinator.is_current(&second, RecoveryTicket(2)));
        });
    }
}
