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
                    if let Some(address) = shortcut(&file).await {
                        gtk::UriLauncher::new(&address?).launch_future(None::<&gtk::Window>).await.map_err(|error| Failure::Open(named(error)))?;
                        return Ok(());
                    }
                    let accounts = super::lifecycle::restore_engine(&context).await.map_err(|error| Failure::Open(sanitized(&error)))?;
                    let engine = context.engine.borrow().clone().ok_or_else(|| Failure::Open((gettext("Synchronization is unavailable. Check the account setup and try again."), false)))?;
                    let mut roots = Vec::new();
                    for account in accounts {
                        if let Ok(Some(config)) = crate::services::configuration::load(&account.id).await {
                            roots.extend(config.pairs().into_iter().map(|pair| pair.local_uri));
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
                    let target = engine.materialize_path(path).await.map_err(|error| Failure::download(&error))?;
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

/// Largest part of an Internet shortcut that is read. Real ones take a few lines.
const SHORTCUT_LIMIT: usize = 64 * 1024;

/// The web address of an Internet shortcut, or None when `file` is not one. Both `.url` and
/// Dropbox `.web` files are ordinary content for synchronization.
pub(crate) async fn shortcut(file: &gio::File) -> Option<Result<String, Failure>> {
    let stream = file.read_future(glib::Priority::DEFAULT).await.ok()?;
    let mut content = Vec::new();
    while content.len() < SHORTCUT_LIMIT {
        let part = stream
            .read_bytes_future(SHORTCUT_LIMIT - content.len(), glib::Priority::DEFAULT)
            .await
            .ok()?;
        if part.is_empty() {
            break;
        }
        content.extend_from_slice(&part);
    }
    shortcut_address(&content).map(|address| {
        address.ok_or_else(|| {
            Failure::Open((
                gettext("This shortcut has no web address that can be opened."),
                false,
            ))
        })
    })
}

/// None when `content` is not an Internet shortcut; Some(None) when it leads to no web page.
/// Files can come from anyone, so nothing but a web address is ever opened.
fn shortcut_address(content: &[u8]) -> Option<Option<String>> {
    let text = String::from_utf8_lossy(content);
    let mut lines = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .skip_while(|line| !line.eq_ignore_ascii_case("[InternetShortcut]"));
    lines.next()?;
    Some(
        lines
            .take_while(|line| !line.starts_with('['))
            .filter_map(|line| line.split_once('='))
            .find(|(key, _)| key.trim().eq_ignore_ascii_case("URL"))
            .map(|(_, address)| address.trim())
            .filter(|address| {
                glib::Uri::parse(address, glib::UriFlags::NONE).is_ok_and(|uri| {
                    ["http", "https"].contains(&uri.scheme().as_str())
                        && uri.host().is_some_and(|host| !host.is_empty())
                })
            })
            .map(str::to_owned),
    )
}

/// Notifies a failed activation. A suppressed failure must not leave the download
/// notice behind.
pub(crate) fn report(app: &impl IsA<gio::Application>, failure: Failure) {
    let event = match &failure {
        // The user already knows: only the download notice has to leave.
        Failure::Cancelled => {
            notifications::withdraw(app, Topic::Materialization);
            return;
        }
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
    /// The user gave the download up.
    Cancelled,
}

impl Failure {
    pub(crate) fn download(error: &drivesync_engine::EngineError) -> Self {
        use drivesync_engine::{EngineErrorKind, SynchronizationErrorKind};
        if error.kind
            == EngineErrorKind::Synchronization(SynchronizationErrorKind::MaterializationCancelled)
        {
            Self::Cancelled
        } else {
            Self::Download(sanitized(error))
        }
    }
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

#[cfg(test)]
mod tests {
    use super::shortcut_address;

    #[test]
    fn internet_shortcuts_lead_only_to_web_addresses() {
        for (content, expected) in [
            (
                "[InternetShortcut]\nURL=https://example.com/a?b=c\n",
                Some(Some("https://example.com/a?b=c")),
            ),
            (
                "\u{feff}[{000214A0-0000-0000-C000-000000000046}]\r\nProp3=19,2\r\n[internetshortcut]\r\nIDList=\r\nurl = http://example.com/\r\n",
                Some(Some("http://example.com/")),
            ),
            ("[InternetShortcut]\nURL=file:///etc/passwd\n", Some(None)),
            ("[InternetShortcut]\nURL=javascript:alert(1)\n", Some(None)),
            ("[InternetShortcut]\nURL=https:///path\n", Some(None)),
            ("[InternetShortcut]\n", Some(None)),
            (
                "[InternetShortcut]\n[Other]\nURL=https://example.com/\n",
                Some(None),
            ),
            ("URL=https://example.com/\n", None),
            ("DriveSync native reference\n{}\n", None),
            ("", None),
        ] {
            assert_eq!(
                shortcut_address(content.as_bytes()),
                expected.map(|address| address.map(str::to_owned)),
                "{content:?}"
            );
        }
        assert_eq!(shortcut_address(b"\xff\xfe\x00"), None);
    }
}
