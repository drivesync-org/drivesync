//! Desktop file activation delegates representation transitions to the public Engine API.
use super::Context;
use crate::services::notifications::{self, Detail, Event, Topic};
use adw::{
    gtk::{gio, glib},
    prelude::*,
};
use gettextrs::gettext;

pub(super) fn install(app: &adw::Application, context: &Context) {
    let context = context.clone();
    let action = gio::SimpleAction::new(
        "open-managed-files",
        Some(&Vec::<String>::static_variant_type()),
    );
    let weak_app = app.downgrade();
    action.connect_activate(move |_, parameter| {
        let Some(app) = weak_app.upgrade() else { return; };
        let Some(paths) = parameter.and_then(|value| value.get::<Vec<String>>()).filter(|paths| paths.len() <= 256) else { return; };
        for uri in paths {
            let file = gio::File::for_uri(&uri);
            let context = context.clone();
            let app = app.clone();
            glib::spawn_future_local(async move {
                let _hold = app.hold();
                let result = async {
                    let accounts = super::lifecycle::restore_engine(&context).await.map_err(|error| Failure::Open(sanitized(&error)))?;
                    let engine = context.engine.borrow().clone().ok_or_else(|| Failure::Open((gettext("Synchronization is unavailable. Check the account setup and try again."), false)))?;
                    let mut roots = Vec::new();
                    for account in accounts {
                        if let Ok(Some(config)) = crate::services::configuration::load(&account.id).await {
                            roots.push(config.local_uri);
                        }
                    }
                    let path = crate::services::local_folder::activation_path(&file, &roots).await.map_err(|error| Failure::Open(named(error)))?;
                    if path.extension().is_none_or(|suffix| suffix != "dsync") {
                        let url = engine.native_reference_url(path).await.map_err(|error| Failure::Open(document(&error)))?;
                        gtk::UriLauncher::new(&url).launch_future(None::<&gtk::Window>).await.map_err(|error| Failure::Open(named(error)))?;
                        return Ok(());
                    }
                    // No consumer acknowledges a visible per-file progress surface. An installed
                    // extension or an optional hidden column is not that acknowledgement.
                    notifications::send(&app, Event::DownloadStarted);
                    let target = engine.materialize_path(path).await.map_err(|error| Failure::Download(sanitized(&error)))?;
                    if !notifications::send(&app, Event::DownloadCompleted) {
                        notifications::withdraw(&app, Topic::Materialization);
                    }
                    let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(&target)));
                    // The reserved suffix has DriveSync as its default handler. Conventional
                    // content with that original suffix needs a chooser to avoid reactivation.
                    launcher.set_always_ask(target.extension().is_some_and(|suffix| suffix == "dsync"));
                    launcher.launch_future(None::<&gtk::Window>).await.map_err(|error| Failure::Open(named(error)))?;
                    Ok(())
                }.await;
                if let Err(failure) = result {
                    report(&app, failure);
                }
            });
        }
    });
    app.add_action(&action);
}

/// Notifies a failed activation. A suppressed failure must not leave the download
/// notice behind.
pub(crate) fn report(app: &impl IsA<gio::Application>, failure: Failure) {
    let event = match &failure {
        Failure::Download((message, names_items)) => Event::DownloadFailed(Detail {
            message,
            names_items: *names_items,
        }),
        Failure::Open((message, names_items)) => Event::OpenFailed(Detail {
            message,
            names_items: *names_items,
        }),
    };
    if !notifications::send(app, event) {
        notifications::withdraw(app, Topic::Materialization);
    }
}

/// Message and whether it can contain file or folder names.
type Message = (String, bool);

/// Separates download failures from launch failures, which are not synchronization failures.
pub(crate) enum Failure {
    Download(Message),
    Open(Message),
}

/// Why the document of a native reference could not be opened.
pub(crate) fn document(error: &drivesync_engine::EngineError) -> Message {
    use drivesync_engine::EngineErrorKind as Kind;
    match error.kind {
        // The Engine asks the service where the document is now.
        Kind::RemoteFolder(_) | Kind::Accounts(_) => (
            gettext("The document could not be found in the cloud. Check your connection and the account, then try again."),
            false,
        ),
        _ => sanitized(error),
    }
}

/// Engine messages are fixed, localized categories without item names.
pub(crate) fn sanitized(error: &drivesync_engine::EngineError) -> Message {
    (crate::core::error_messages::engine_error(error), false)
}

/// System errors can quote paths.
pub(crate) fn named(error: glib::Error) -> Message {
    (error.to_string(), true)
}
