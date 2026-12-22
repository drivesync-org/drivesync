//! Reusable Adwaita/GTK presentation primitives for account screens.
//!
//! Layout helpers have no direct access to the DriveSync engine or storage.
use adw::{gtk, prelude::*};

/// Creates a non-markup action row with a leading icon and selectable subtitle.
pub(crate) fn row(title: &str, subtitle: &str, icon: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .title_lines(0)
        .subtitle_lines(0)
        .use_markup(false)
        .subtitle_selectable(true)
        .build();
    row.add_prefix(&gtk::Image::from_icon_name(icon));
    row
}
/// Wraps a widget in a horizontally constrained scrollable container.
///
/// The clamp controls the preferred width. Oversized content can scroll
/// without imposing its minimum width on the surrounding split view.
pub(crate) fn scroll(content: &impl IsA<gtk::Widget>, maximum: i32) -> gtk::ScrolledWindow {
    let clamp = adw::Clamp::builder()
        .maximum_size(maximum)
        .child(content)
        .build();
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .propagate_natural_width(false)
        .child(&clamp)
        .build()
}
/// Creates a vertical content container with consistent 24px margins.
pub(crate) fn content() -> gtk::Box {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 24);
    content.set_margin_start(24);
    content.set_margin_end(24);
    content.set_margin_top(24);
    content.set_margin_bottom(24);
    content
}

/// Loads SVG source as a scalable icon, without temporary files or theme lookup.
pub(crate) fn svg_icon(svg: &str, size: i32) -> gtk::Image {
    let bytes = gtk::glib::Bytes::from_owned(svg.as_bytes().to_vec());
    let icon = gtk::gio::BytesIcon::new(&bytes);
    let image = gtk::Image::from_gicon(&icon);
    image.set_pixel_size(size);
    image
}

/// Uses the installed profile's artwork for application branding inside the UI.
pub(crate) fn application_icon(size: i32) -> gtk::Image {
    let source = if crate::application::APP_ID.ends_with(".Devel") {
        include_str!("../../../data/icons/hicolor/scalable/apps/com.rtosta.DriveSync.Devel.svg")
    } else {
        include_str!("../../../data/icons/hicolor/scalable/apps/com.rtosta.DriveSync.svg")
    };
    svg_icon(source, size)
}

/// Opens a public page in the browser, above the window that contains `widget`.
/// A failure is only logged: these pages are never needed to continue.
pub(crate) fn open_uri(widget: &impl IsA<gtk::Widget>, uri: &str) {
    let parent = widget.root().and_downcast::<gtk::Window>();
    gtk::UriLauncher::new(uri).launch(parent.as_ref(), gtk::gio::Cancellable::NONE, |result| {
        if let Err(error) = result {
            gtk::glib::g_warning!("DriveSync", "Cannot open the browser: {error}");
        }
    });
}
