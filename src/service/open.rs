//! File activation in the service: materializes placeholders and opens them without
//! a toolkit, through GIO, which uses the desktop portal inside the sandbox.
use crate::application::activation::{document, named, report, sanitized, shortcut, Failure};
use crate::services::{
    desktop_integration::{self as desktop, Slot},
    notifications::{self, Event, Topic},
};
use adw::{
    gtk::{gio, glib},
    prelude::*,
};
use drivesync_engine::{Engine, ListAccountsRequest};
use gettextrs::gettext;
use std::time::Duration;
use tokio::sync::watch;

/// How long a surface outside DriveSync has to list a download before it is notified.
const LISTED_WITHIN: Duration = Duration::from_secs(3);
const LISTING_CHECK: Duration = Duration::from_millis(100);

/// Opens one activated file, reporting failures as the interface does.
/// `context` carries the focus of the application that asked for it, and `restored` tells when
/// the saved accounts are synchronizing.
pub(super) async fn open(
    app: gio::Application,
    engine: Engine,
    desktop: Slot,
    file: gio::File,
    context: gio::AppLaunchContext,
    restored: watch::Receiver<bool>,
) {
    let _hold = app.hold();
    if let Err(failure) = open_file(&app, &engine, &desktop, &file, &context, restored).await {
        report(&app, failure);
    }
}

async fn open_file(
    app: &gio::Application,
    engine: &Engine,
    desktop: &Slot,
    file: &gio::File,
    context: &gio::AppLaunchContext,
    mut restored: watch::Receiver<bool>,
) -> Result<(), Failure> {
    if let Some(address) = shortcut(file).await {
        return gio::AppInfo::launch_default_for_uri_future(&address?, Some(context))
            .await
            .map_err(|error| Failure::Open(named(error)));
    }
    // The desktop may have started the service for this file, before any account is available.
    let _ = restored.wait_for(|restored| *restored).await;
    let accounts = engine
        .list_accounts(ListAccountsRequest { provider: None })
        .await
        .map_err(|error| Failure::Open(sanitized(&error)))?
        .accounts;
    let mut roots = Vec::new();
    for account in accounts {
        if let Ok(Some(config)) = crate::services::configuration::load(&account.id).await {
            roots.extend(config.pairs().into_iter().map(|pair| pair.local_uri));
        }
    }
    if super::other_profile::take(file, &roots, context).await {
        return Ok(());
    }
    let path = crate::services::local_folder::activation_path(file, &roots)
        .await
        .map_err(|error| Failure::Open(named(error)))?;
    if path.extension().is_none_or(|suffix| suffix != "dsync") {
        let url = engine
            .native_reference_url(path)
            .await
            .map_err(|error| Failure::Open(document(&error)))?;
        return gio::AppInfo::launch_default_for_uri_future(&url, Some(context))
            .await
            .map_err(|error| Failure::Open(named(error)));
    }
    let announcement =
        glib::spawn_future_local(announce(app.clone(), desktop.clone(), path.clone()));
    let result = engine.materialize_path(path.clone()).await;
    announcement.abort();
    let target = match result {
        Ok(target) => target,
        Err(error) => {
            let failure = Failure::download(&error);
            if let Failure::Download((message, _)) = &failure {
                if listed(desktop, || {
                    desktop::explain_failure(desktop, &path, message)
                })
                .await
                {
                    notifications::withdraw(app, Topic::Materialization);
                    return Ok(());
                }
            }
            return Err(failure);
        }
    };
    if presented(desktop) || !notifications::send(app, Event::DownloadCompleted) {
        notifications::withdraw(app, Topic::Materialization);
    }
    // The reserved suffix has DriveSync as its default handler. Conventional content
    // with that original suffix needs a chooser to avoid reactivation.
    if target.extension().is_some_and(|suffix| suffix == "dsync") {
        return choose_application(&target, context)
            .await
            .map_err(Failure::Open);
    }
    let uri = gio::File::for_path(&target).uri();
    gio::AppInfo::launch_default_for_uri_future(&uri, Some(context))
        .await
        .map_err(|error| Failure::Open(named(error)))
}

/// Whether a surface outside DriveSync shows downloads instead of the notifications.
fn presented(desktop: &Slot) -> bool {
    notifications::replaced(desktop::presents_transfers(desktop))
}

/// Waits for `check` while a surface shows downloads. The Engine view that lists a
/// download, or its failure, may arrive just after the operation it describes.
async fn listed(desktop: &Slot, mut check: impl FnMut() -> bool) -> bool {
    let mut waited = Duration::ZERO;
    while presented(desktop) && waited < LISTED_WITHIN {
        if check() {
            return true;
        }
        glib::timeout_future(LISTING_CHECK).await;
        waited += LISTING_CHECK;
    }
    false
}

/// Notifies the download, unless it is listed for a surface that shows downloads.
async fn announce(app: gio::Application, desktop: Slot, path: std::path::PathBuf) {
    if !listed(&desktop, || desktop::lists_download(&desktop, &path)).await {
        notifications::send(&app, Event::DownloadStarted);
    }
}

/// Asks the desktop portal to open `target` with an application the user chooses.
async fn choose_application(
    target: &std::path::Path,
    context: &gio::AppLaunchContext,
) -> Result<(), (String, bool)> {
    let unavailable = || {
        (
            gettext("No application chooser is available to open this file."),
            false,
        )
    };
    let file = std::fs::File::open(target).map_err(|_| unavailable())?;
    let connection = gio::bus_get_future(gio::BusType::Session)
        .await
        .map_err(|_| unavailable())?;
    let descriptors = gio::UnixFDList::new();
    let index = descriptors.append(&file).map_err(|_| unavailable())?;
    let options = glib::VariantDict::new(None);
    options.insert("ask", true);
    if let Some(token) = context.startup_notify_id(gio::AppInfo::NONE, &[]) {
        options.insert("activation_token", token.as_str());
    }
    let parameters = glib::Variant::tuple_from_iter([
        "".to_variant(),
        glib::variant::Handle(index).to_variant(),
        options.end(),
    ]);
    connection
        .call_with_unix_fd_list_future(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.OpenURI",
            "OpenFile",
            Some(&parameters),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            Some(&descriptors),
        )
        .await
        .map(|_| ())
        .map_err(|_| unavailable())
}
