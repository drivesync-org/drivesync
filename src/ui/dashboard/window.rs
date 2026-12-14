//! Main application window composition, independent of startup operations.
use crate::services::preferences::{Preferences, WindowState};
use adw::{gtk, prelude::*};
/// Builds the main window, restores its preferred geometry and mounts its root.
pub(crate) fn build(
    app: &adw::Application,
    content: &impl IsA<gtk::Widget>,
) -> adw::ApplicationWindow {
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("DriveSync")
        .default_width(960)
        .default_height(720)
        .width_request(360)
        .height_request(360)
        .build();
    window.set_content(Some(content));
    let preferences = Preferences::load();
    let state = WindowState::load();
    if let (true, Some((width, height))) = (preferences.restore_window_size, state.size) {
        window.set_default_size(width, height);
    }
    if preferences.restore_window_state && state.maximized {
        window.maximize();
    }
    // Connected before background handling so hiding or quitting still records it.
    window.connect_close_request(|window| {
        record(window);
        gtk::glib::Propagation::Proceed
    });
    let weak = window.downgrade();
    app.connect_shutdown(move |_| {
        if let Some(window) = weak.upgrade() {
            record(&window);
        }
    });
    window
}

/// Default size tracks the unmaximized size, so maximizing never replaces it.
fn record(window: &adw::ApplicationWindow) {
    let (width, height) = window.default_size();
    let maximized = window.is_maximized();
    WindowState::update(|state| {
        if width > 0 && height > 0 {
            state.size = Some((width, height));
        }
        state.maximized = maximized;
    });
}
