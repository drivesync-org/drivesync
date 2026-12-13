//! Compact startup view for restoring previously saved Google accounts.
//!
//! Presentation widgets are independent of credential verification and
//! dashboard routing, which run in the controller.
use adw::{gtk, prelude::*};
use gettextrs::gettext;

/// Handles for the status and controls of the startup restoration panel.
pub(super) struct RestorationView {
    pub(super) panel: adw::StatusPage,
    pub(super) spinner: adw::Spinner,
    pub(super) retry: gtk::Button,
}

/// Creates a restoration-status panel without starting any I/O.
pub(super) fn build() -> RestorationView {
    let panel = adw::StatusPage::builder()
        .title(gettext("Checking saved accounts…"))
        .vexpand(true)
        .build();
    let controls = gtk::Box::new(gtk::Orientation::Vertical, 8);
    controls.set_halign(gtk::Align::Center);
    let spinner = adw::Spinner::new();
    let retry = gtk::Button::with_label(&gettext("Try Again"));
    retry.set_visible(false);
    controls.append(&spinner);
    controls.append(&retry);
    panel.set_child(Some(&controls));
    RestorationView {
        panel,
        spinner,
        retry,
    }
}
