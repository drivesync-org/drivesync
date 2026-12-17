//! Desktop background permission, discoverable notifications and window activation.
//!
//! Closing the window ends this process; the synchronization service keeps running
//! when the user chose so. Automatic startup is requested through the Background
//! portal and starts only the service.
use crate::services::background as portal;
use crate::services::notifications::{self, Event, Topic};
mod startup;
pub(crate) use startup::{configure_application, install_startup};

use adw::{
    gtk::{gio, glib},
    prelude::*,
};
use std::{cell::Cell, rc::Rc};

/// Installs application actions and intercepts close until background permission
/// has been obtained. All portal communication runs on the GTK main context.
pub(crate) fn install(app: &adw::Application, window: &adw::ApplicationWindow) {
    let activations = Rc::new(Cell::new(0u64));
    let shown = activations.clone();
    let show = gio::SimpleAction::new("show", None);
    let weak_window = window.downgrade();
    let weak_app = app.downgrade();
    show.connect_activate(move |_, _| {
        if let (Some(window), Some(app)) = (weak_window.upgrade(), weak_app.upgrade()) {
            shown.set(shown.get().wrapping_add(1));
            notifications::withdraw(&app, Topic::Background);
            presentation_window(&app, window.upcast_ref()).present();
        }
    });
    app.add_action(&show);
    app.connect_activate(|app| app.activate_action("show", None));
    app.connect_shutdown(|app| notifications::withdraw(app, Topic::Background));

    window.connect_close_request(move |window| {
        // Setup owns asynchronous logout before exit; background policy must not
        // intercept its close request or hide an unfinished account.
        if window.widget_name() == "drivesync-account-setup" {
            return glib::Propagation::Proceed;
        }
        let Some(app) = window.application() else {
            return glib::Propagation::Proceed;
        };
        if !crate::services::preferences::Preferences::load().keep_running {
            // Quitting confirms and stops synchronization before the window goes away.
            app.activate_action("quit", None);
            return glib::Propagation::Stop;
        }
        // The service keeps synchronizing; this process ends with its window and
        // releases the toolkit's memory.
        activations.set(activations.get().wrapping_add(1));
        notifications::send(&app, Event::Background);
        app.quit();
        glib::Propagation::Stop
    });
}

/// OAuth setup takes priority over a dashboard behind it. Otherwise preserve
/// the active visible window before falling back to the hidden primary window.
fn presentation_window(app: &adw::Application, primary: &gtk::Window) -> gtk::Window {
    app.windows()
        .into_iter()
        .find(|window| {
            window.is_visible()
                && matches!(
                    window.widget_name().as_str(),
                    "drivesync-account-setup" | "google-account-connection"
                )
        })
        .or_else(|| app.active_window().filter(|window| window.is_visible()))
        .unwrap_or_else(|| primary.clone())
}

#[cfg(test)]
mod tests;
