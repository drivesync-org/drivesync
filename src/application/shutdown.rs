//! Explicit quit: optional confirmation while synchronizing, then a bounded,
//! orderly Engine stop. Window-close preferences never bypass this path.
use super::Context;
use crate::services::preferences::Preferences;
use adw::{gtk::glib, prelude::*};
use gettextrs::gettext;
use std::{cell::Cell, rc::Rc, time::Duration};

/// Upper bound for waiting on in-flight operations. An operation still uncertain
/// afterwards stays in Inventory for recovery at the next start.
const STOP_TIMEOUT: Duration = Duration::from_secs(30);

/// Registers `app.quit` (Ctrl+Q), shared by the menu, notifications and closing
/// the window when DriveSync is set to quit.
pub(crate) fn install(app: &adw::Application, window: &adw::ApplicationWindow, context: &Context) {
    let quitting = Rc::new(Cell::new(false));
    let action = adw::gtk::gio::SimpleAction::new("quit", None);
    let weak_app = app.downgrade();
    let weak_window = window.downgrade();
    let context = context.clone();
    action.connect_activate(move |_, _| {
        let (Some(app), Some(window)) = (weak_app.upgrade(), weak_window.upgrade()) else {
            return;
        };
        // Setup owns asynchronous logout before exit; request quit after it closes.
        if window.widget_name() == "drivesync-account-setup" {
            window.close();
            return;
        }
        if let Some(setup) = app
            .windows()
            .into_iter()
            .find(|window| window.widget_name() == "drivesync-account-setup")
        {
            let weak = app.downgrade();
            setup.connect_destroy(move |_| {
                if let Some(app) = weak.upgrade() {
                    app.activate_action("quit", None);
                }
            });
            setup.close();
            return;
        }
        request(&app, &window, &context, &quitting);
    });
    app.add_action(&action);
    app.set_accels_for_action("app.quit", &["<Primary>q"]);
}

fn request(
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    context: &Context,
    quitting: &Rc<Cell<bool>>,
) {
    if quitting.get() {
        return;
    }
    let synchronizing = context
        .engine
        .borrow()
        .as_ref()
        .is_some_and(|engine| engine.synchronization_view().working_accounts > 0);
    if !synchronizing || !Preferences::load().confirm_quit_while_synchronizing {
        stop_and_quit(app, context, quitting);
        return;
    }
    let dialog = adw::AlertDialog::builder()
        .heading(gettext("Quit DriveSync?"))
        .body(gettext("Synchronization is in progress. Operations will be stopped safely and resume the next time DriveSync starts."))
        .build();
    dialog.add_responses(&[("cancel", &gettext("Cancel")), ("quit", &gettext("Quit"))]);
    dialog.set_response_appearance("quit", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.set_widget_name("quit-confirmation");
    let weak_app = app.downgrade();
    let context = context.clone();
    let quitting = quitting.clone();
    dialog.connect_response(None, move |_, response| {
        if let (Some(app), "quit") = (weak_app.upgrade(), response) {
            stop_and_quit(&app, &context, &quitting);
        }
    });
    // A quit requested from a notification has no visible parent yet.
    window.present();
    dialog.present(Some(window));
}

/// Stops admission for every account and waits for current operations before
/// exiting. The application is held so hiding its windows cannot end it early.
fn stop_and_quit(app: &adw::Application, context: &Context, quitting: &Rc<Cell<bool>>) {
    if quitting.replace(true) {
        return;
    }
    let Some(engine) = context.engine.borrow().clone() else {
        app.quit();
        return;
    };
    let hold = app.hold();
    for window in app.windows() {
        window.set_visible(false);
    }
    let app = app.downgrade();
    glib::spawn_future_local(async move {
        let accounts: Vec<_> = engine
            .synchronization_view()
            .accounts
            .keys()
            .cloned()
            .collect();
        let stop = async {
            for account in accounts {
                if let Err(error) = engine.stop_synchronization(account).await {
                    glib::g_warning!("DriveSync", "Cannot stop synchronization: {error:?}");
                }
            }
        };
        if glib::future_with_timeout(STOP_TIMEOUT, stop).await.is_err() {
            glib::g_warning!("DriveSync", "Synchronization did not stop in time");
        }
        drop(hold);
        if let Some(app) = app.upgrade() {
            app.quit();
        }
    });
}
