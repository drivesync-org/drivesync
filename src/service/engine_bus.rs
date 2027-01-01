//! Serves the Engine to interfaces in other processes.
use crate::client::contract::{self, decode, encode};
use crate::services::desktop_integration;
use adw::{
    gtk::{gio, glib},
    prelude::*,
};
use drivesync_engine::{sync_view::ViewSubscription, AccountId, Engine};
use std::{cell::RefCell, collections::BTreeSet, rc::Rc};

/// Keeps the Engine object exported while alive.
pub(crate) struct EngineBus {
    bus: gio::DBusConnection,
    registration: Option<gio::RegistrationId>,
    _views: glib::JoinHandle<()>,
}

impl Drop for EngineBus {
    fn drop(&mut self) {
        if let Some(registration) = self.registration.take() {
            let _ = self.bus.unregister_object(registration);
        }
        self._views.abort();
    }
}

impl EngineBus {
    /// Exports the Engine on `bus` and announces view changes until dropped. `quit`
    /// runs after a client's `Quit` call has been answered.
    pub(crate) fn export(
        bus: &gio::DBusConnection,
        engine: Engine,
        desktop: desktop_integration::Slot,
        quit: Rc<dyn Fn()>,
    ) -> Result<Self, glib::Error> {
        let node = gio::DBusNodeInfo::for_xml(&contract::xml())?;
        let interface = node.lookup_interface(contract::INTERFACE).ok_or_else(|| {
            glib::Error::new(gio::IOErrorEnum::InvalidData, "missing engine interface")
        })?;
        let served = engine.clone();
        let registration = bus
            .register_object(contract::PATH, &interface)
            .method_call(
                move |_bus, _sender, _path, _interface, method, parameters, invocation| {
                    let Some((arguments,)) = parameters.get::<(String,)>() else {
                        invocation.return_dbus_error(
                            "org.freedesktop.DBus.Error.InvalidArgs",
                            "Expected one JSON string",
                        );
                        return;
                    };
                    if method == contract::QUIT {
                        invocation.return_value(Some(&("null",).to_variant()));
                        quit();
                        return;
                    }
                    if contract::APPLICATION_METHODS.contains(&method) {
                        let (engine, desktop) = (served.clone(), desktop.clone());
                        let method = method.to_owned();
                        glib::spawn_future_local(async move {
                            match application_duty(&engine, &desktop, &method, &arguments).await {
                                Some(result) => {
                                    invocation.return_value(Some(&(result,).to_variant()))
                                }
                                None => invocation.return_dbus_error(
                                    "org.freedesktop.DBus.Error.InvalidArgs",
                                    "Invalid arguments",
                                ),
                            }
                        });
                        return;
                    }
                    if let Some(answered) = desktop_duty(&served, &desktop, method, &arguments) {
                        match answered {
                            Some(()) => invocation.return_value(Some(&("null",).to_variant())),
                            None => invocation.return_dbus_error(
                                "org.freedesktop.DBus.Error.InvalidArgs",
                                "Invalid arguments",
                            ),
                        }
                        return;
                    }
                    let engine = served.clone();
                    let method = method.to_owned();
                    glib::spawn_future_local(async move {
                        match dispatch(&engine, &method, &arguments).await {
                            Some(result) => invocation.return_value(Some(&(result,).to_variant())),
                            None => invocation.return_dbus_error(
                                "org.freedesktop.DBus.Error.InvalidArgs",
                                "Unknown method or invalid arguments",
                            ),
                        }
                    });
                },
            )
            .build()?;
        let views = glib::spawn_future_local(announce_views(bus.clone(), engine));
        Ok(Self {
            bus: bus.clone(),
            registration: Some(registration),
            _views: views,
        })
    }
}

/// Emits `ViewChanged` for the Engine view and for every account view it lists.
async fn announce_views(bus: gio::DBusConnection, engine: Engine) {
    let emit = Rc::new(move |scope: &str| {
        let _ = bus.emit_signal(
            None,
            contract::PATH,
            contract::INTERFACE,
            contract::VIEW_CHANGED,
            Some(&(scope,).to_variant()),
        );
    });
    let followed: Rc<RefCell<BTreeSet<AccountId>>> = Rc::default();
    let mut global = engine.subscribe_synchronization_view();
    loop {
        let view = global.current();
        for id in view.accounts.keys() {
            if followed.borrow_mut().insert(id.clone()) {
                if let Some(subscription) = engine.subscribe_account_synchronization_view(id) {
                    glib::spawn_future_local(follow_account(
                        id.clone(),
                        subscription,
                        emit.clone(),
                        followed.clone(),
                    ));
                }
            }
        }
        emit("");
        if global.changed().await.is_none() {
            return;
        }
    }
}

async fn follow_account(
    id: AccountId,
    mut subscription: ViewSubscription<drivesync_engine::sync_view::AccountView>,
    emit: Rc<dyn Fn(&str)>,
    followed: Rc<RefCell<BTreeSet<AccountId>>>,
) {
    while subscription.changed().await.is_some() {
        emit(&id.0);
    }
    // The account was removed; a later account with the same id is followed again.
    followed.borrow_mut().remove(&id);
    emit(&id.0);
}

/// Applies a desktop duty; `None` when `method` is not one, `Some(None)` for bad input.
fn desktop_duty(
    engine: &Engine,
    desktop: &desktop_integration::Slot,
    method: &str,
    arguments: &str,
) -> Option<Option<()>> {
    Some(match method {
        contract::PUBLISH_ROOT => {
            type Folders = Vec<(String, std::path::PathBuf)>;
            decode::<(AccountId, Option<std::path::PathBuf>, Folders)>(arguments)
                // Callers of earlier versions only know accounts with a single folder.
                .or_else(|| decode(arguments).map(|(account, path)| (account, path, Vec::new())))
                .map(|(account, path, folders)| {
                    desktop_integration::configured_root(&account, path.as_deref(), &folders)
                })
        }
        contract::SHARE_DETAILS => decode::<(bool,)>(arguments)
            .map(|(value,)| desktop_integration::set_share_details(desktop, value)),
        contract::SHOW_SERVICE_LOGOS => decode::<(bool,)>(arguments)
            .map(|(value,)| desktop_integration::set_service_logos(desktop, value)),
        contract::SHOW_FOLDER_STATUS => decode::<(bool,)>(arguments)
            .map(|(value,)| desktop_integration::set_folder_status(desktop, value)),
        contract::ACCOUNTS_CHANGED => {
            let (desktop, engine) = (desktop.clone(), engine.clone());
            glib::spawn_future_local(async move {
                desktop_integration::refresh_accounts(&desktop, &engine).await;
            });
            Some(())
        }
        _ => return None,
    })
}

/// Failure of an application duty, as a stable name that interfaces translate.
#[derive(serde::Serialize)]
enum DutyError {
    /// The preferences or the configuration could not be read or written.
    Storage,
}

/// Runs an application duty; `None` for bad input. Configuration answers carry the
/// service's translated reason, as the checks that produce it are shared with GTK.
async fn application_duty(
    engine: &Engine,
    desktop: &desktop_integration::Slot,
    method: &str,
    arguments: &str,
) -> Option<String> {
    use crate::services::{configuration, configuration::Configuration, preferences::Preferences};
    match method {
        contract::CAPABILITIES => encode(&serde_json::json!({
            "interface_contract": crate::service::interface::INTERFACE_CONTRACT,
            "methods": contract::METHODS,
        })),
        contract::PREFERENCES => encode(&Preferences::load()),
        contract::SET_PREFERENCES => {
            let (value,): (Preferences,) = decode(arguments)?;
            let previous = Preferences::load();
            if value.save().is_err() {
                return encode(&Err::<(), _>(DutyError::Storage));
            }
            apply_preferences(engine, desktop, &previous, &value);
            encode(&Ok::<(), DutyError>(()))
        }
        contract::SAVED_CONFIGURATION => {
            let (account,): (AccountId,) = decode(arguments)?;
            encode(
                &configuration::load(&account)
                    .await
                    .map_err(|_| DutyError::Storage),
            )
        }
        contract::SAVE_CONFIGURATION => {
            let (value, nickname): (Configuration, Option<String>) = decode(arguments)?;
            let client = crate::client::EngineClient::in_process(engine.clone());
            let saved = match nickname {
                Some(nickname) => {
                    configuration::save_checked_with_nickname(&client, value, &nickname).await
                }
                None => configuration::save_checked(&client, value).await,
            };
            desktop_integration::refresh_accounts(desktop, engine).await;
            encode(&saved)
        }
        contract::LEFTOVER_ITEMS => {
            let (value,): (Configuration,) = decode(arguments)?;
            let client = crate::client::EngineClient::in_process(engine.clone());
            encode(&client.leftover_items(&value).await)
        }
        contract::PREPARE_DEFAULT_FOLDER => {
            let (label,): (String,) = decode(arguments)?;
            encode(&crate::services::local_folder::prepare_default_folder(
                &label,
            ))
        }
        contract::AVAILABLE_VERSION => encode(
            &crate::services::updates::available()
                .await
                .map(|version| version.to_string()),
        ),
        contract::REMOVE_CONFIGURATION => {
            let (account,): (AccountId,) = decode(arguments)?;
            let removed = configuration::remove(&account)
                .await
                .map_err(|_| DutyError::Storage);
            desktop_integration::refresh_accounts(desktop, engine).await;
            encode(&removed)
        }
        _ => None,
    }
}

/// Applies the saved preferences that the service carries out itself.
fn apply_preferences(
    engine: &Engine,
    desktop: &desktop_integration::Slot,
    previous: &crate::services::preferences::Preferences,
    value: &crate::services::preferences::Preferences,
) {
    if engine
        .set_performance(value.performance.settings())
        .is_err()
    {
        glib::g_warning!("DriveSync", "Saved performance settings were not accepted");
    }
    if previous.share_synchronization_details != value.share_synchronization_details {
        desktop_integration::set_share_details(desktop, value.share_synchronization_details);
    }
    if previous.show_service_logos != value.show_service_logos {
        desktop_integration::set_service_logos(desktop, value.show_service_logos);
    }
    if previous.show_folder_status != value.show_folder_status {
        desktop_integration::set_folder_status(desktop, value.show_folder_status);
    }
    if (previous.autostart, previous.start_in_background)
        != (value.autostart, value.start_in_background)
    {
        glib::spawn_future_local(async {
            crate::services::background::request().await;
        });
    }
}

/// Runs one method with its JSON arguments; `None` for an unknown method or bad input.
async fn dispatch(engine: &Engine, method: &str, arguments: &str) -> Option<String> {
    macro_rules! call {
        ($($argument:ident: $type:ty),* => $call:expr) => {{
            let ($($argument,)*): ($($type,)*) = decode(arguments)?;
            encode(&$call)
        }};
    }
    match method {
        "ListAccounts" => call!(request: _ => engine.list_accounts(request).await),
        "UpdateAccount" => call!(request: _ => engine.update_account(request).await),
        "DisconnectAccount" => call!(request: _ => engine.disconnect_account(request).await),
        "BeginSignIn" => call!(request: _ => engine.begin_sign_in(request).await),
        "BeginSignInWithCredentials" => call!(request: _, file: std::path::PathBuf =>
            engine.begin_sign_in_with_credentials(request, file).await),
        "ValidateCredentials" => call!(provider: _, file: std::path::PathBuf =>
            engine.validate_credentials(provider, file).await),
        "FinishSignIn" => call!(request: _ => engine.finish_sign_in(request).await),
        "CancelSignIn" => call!(request: _ => engine.cancel_sign_in(request)),
        "RemoteFolder" => call!(account: AccountId, id: String =>
            engine.remote_folder(account, id).await),
        "RemoteFolderRoot" => call!(account: AccountId => engine.remote_folder_root(account).await),
        "ListRemoteFolders" => call!(request: _ => engine.list_remote_folders(request).await),
        "ConfigureSynchronization" => call!(request: _, preferences: _ =>
            engine.configure_synchronization_with_preferences(request, preferences).await),
        "ConfigureSelectedFolders" => call!(request: _, preferences: _ =>
            engine.configure_selected_folders(request, preferences).await),
        "SelectedFolders" => call!(account: AccountId => engine.selected_folders(&account)),
        "StopSynchronization" => call!(account: AccountId =>
            engine.stop_synchronization(account).await),
        "SynchronizationStatus" => call!(account: AccountId =>
            engine.synchronization_status(account).await),
        "SetPerformance" => call!(settings: _ => engine.set_performance(settings)),
        "SynchronizationView" => call!(=> engine.synchronization_view()),
        "AccountSynchronizationView" => call!(account: AccountId =>
            engine.account_synchronization_view(&account)),
        "SynchronizationFailureDetails" => call!(account: AccountId =>
            engine.synchronization_failure_details(&account)),
        "RetryVerification" => call!(account: AccountId =>
            engine.retry_verification(account).await),
        "UnlockCredentials" => call!(account: AccountId =>
            engine.unlock_credentials(account).await),
        "CompareAgain" => call!(account: AccountId, item: _ =>
            engine.compare_again(account, item).await),
        "DismissProblem" => call!(account: AccountId, item: _ =>
            engine.dismiss_problem(account, item).await),
        "RecentSynchronizationActivity" => call!(account: AccountId, limit: usize =>
            engine.recent_synchronization_activity(account, limit).await),
        "ListConflicts" => call!(account: AccountId => engine.list_conflicts(account).await),
        "ConflictResolutionStatus" => call!(account: AccountId, conflict: _ =>
            engine.conflict_resolution_status(account, conflict).await),
        "ResolveConflict" => call!(request: _ => engine.resolve_conflict(request).await),
        "PendingDeletions" => call!(account: AccountId => engine.pending_deletions(account).await),
        "AnswerDeletions" => call!(account: AccountId, ids: Vec<String>, allow: bool =>
            engine.answer_deletions(account, ids, allow).await),
        "MaterializePath" => call!(path: std::path::PathBuf => engine.materialize_path(path).await),
        "NativeReferenceUrl" => call!(path: std::path::PathBuf =>
            engine.native_reference_url(path).await),
        _ => None,
    }
}
