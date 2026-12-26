//! Native presentation sections for revision-bound conflict review.
use adw::{gtk, prelude::*};
use drivesync_engine::conflicts::ConflictVersion;
use gettextrs::gettext;

pub(super) fn text(value: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(value)
        .wrap(true)
        .xalign(0.0)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .hexpand(true)
        .build()
}

/// Installs the review styles for as long as `window` exists.
pub(super) fn install_style(window: &gtk::Window) {
    let css = gtk::CssProvider::new();
    css.load_from_string(include_str!("style.css"));
    let display = gtk::prelude::WidgetExt::display(window);
    gtk::style_context_add_provider_for_display(
        &display,
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    window.connect_destroy(move |_| {
        gtk::style_context_remove_provider_for_display(&display, &css);
    });
}

/// One replica: what is known about it and the control that keeps it.
#[derive(Clone)]
pub(super) struct VersionCard {
    pub(super) card: gtk::Box,
    pub(super) choice: gtk::CheckButton,
    pub(super) size: gtk::Label,
    pub(super) modified: gtk::Label,
    pub(super) newest: gtk::Label,
}

impl VersionCard {
    pub(super) fn new(
        title: &str,
        icon: &str,
        action: &str,
        group: Option<&gtk::CheckButton>,
    ) -> Self {
        let card = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        for class in ["card", "activatable", "conflict-version"] {
            card.add_css_class(class);
        }
        let choice = gtk::CheckButton::builder()
            .valign(gtk::Align::Start)
            .build();
        choice.set_group(group);
        choice.update_property(&[gtk::accessible::Property::Label(action)]);
        card.append(&choice);

        let body = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        header.append(&gtk::Image::from_icon_name(icon));
        let heading = text(title);
        heading.add_css_class("heading");
        header.append(&heading);
        let newest = gtk::Label::builder()
            .label(gettext("Most recent"))
            .css_classes(["caption-heading", "conflict-newest"])
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        header.append(&newest);
        body.append(&header);
        let modified = text("");
        body.append(&modified);
        let size = text("");
        size.add_css_class("dim-label");
        body.append(&size);
        card.append(&body);

        // The whole card selects the version; the radio button keeps keyboard access.
        let click = gtk::GestureClick::new();
        click.connect_released({
            let choice = choice.downgrade();
            move |_, _, _, _| {
                if let Some(choice) = choice.upgrade().filter(|choice| choice.is_sensitive()) {
                    choice.set_active(true);
                }
            }
        });
        card.add_controller(click);
        choice.connect_toggled({
            let card = card.downgrade();
            move |choice| {
                if let Some(card) = card.upgrade() {
                    if choice.is_active() {
                        card.add_css_class("selected");
                    } else {
                        card.remove_css_class("selected");
                    }
                }
            }
        });
        Self {
            card,
            choice,
            size,
            modified,
            newest,
        }
    }

    pub(super) fn set(&self, version: &ConflictVersion, other: &ConflictVersion) {
        self.size.set_visible(!version.deleted);
        if version.deleted {
            self.modified.set_label(&gettext("The file was deleted."));
            self.newest.set_visible(false);
            return;
        }
        let unavailable = || gettext("Unavailable");
        self.modified
            .set_label(&gettext("Modified: {date}").replace(
                "{date}",
                &modified(version, other).unwrap_or_else(unavailable),
            ));
        self.size.set_label(
            &gettext("Size: {size}")
                .replace("{size}", &size(version, other).unwrap_or_else(unavailable)),
        );
        self.newest.set_visible(
            !other.deleted
                && version
                    .modified_at
                    .zip(other.modified_at)
                    .is_some_and(|(own, other)| own.unix_millis > other.unix_millis),
        );
    }
}

/// The rounded size, or the exact one when rounding would hide the difference.
fn size(version: &ConflictVersion, other: &ConflictVersion) -> Option<String> {
    let rounded = |size| gtk::glib::format_size(size).to_string();
    let own = version.size?;
    let hidden = other
        .size
        .is_some_and(|other| other != own && rounded(other) == rounded(own));
    Some(if hidden {
        gtk::glib::format_size_full(own, gtk::glib::FormatSizeFlags::LONG_FORMAT).to_string()
    } else {
        rounded(own)
    })
}

/// The local date, with milliseconds only when the copies differ within the same second.
fn modified(version: &ConflictVersion, other: &ConflictVersion) -> Option<String> {
    let own = version.modified_at?.unix_millis;
    let date = gtk::glib::DateTime::from_unix_utc(own.div_euclid(1000))
        .and_then(|date| date.to_local())
        .and_then(|date| date.format("%x %X"))
        .ok()?;
    let hidden = other.modified_at.is_some_and(|other| {
        other.unix_millis != own && other.unix_millis.div_euclid(1000) == own.div_euclid(1000)
    });
    Some(if hidden {
        format!("{date}.{:03}", own.rem_euclid(1000))
    } else {
        date.to_string()
    })
}

/// Provider version and checksum of one replica, or nothing when neither is known.
pub(super) fn technical(title: &str, version: &ConflictVersion) -> Option<String> {
    let mut details = Vec::new();
    if let Some(number) = version.provider_version {
        details.push(gettext("Version {version}").replace("{version}", &number.to_string()));
    }
    if let Some(checksum) = &version.checksum {
        details.push(format!("{} {}", checksum.algorithm, checksum.value));
    }
    (!details.is_empty()).then(|| format!("{title}\n{}", details.join("\n")))
}
