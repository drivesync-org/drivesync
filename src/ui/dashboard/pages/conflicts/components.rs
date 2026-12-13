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

pub(super) fn card() -> gtk::Box {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 12);
    outer.add_css_class("card");
    let inner = gtk::Box::new(gtk::Orientation::Vertical, 12);
    inner.set_margin_top(16);
    inner.set_margin_bottom(16);
    inner.set_margin_start(16);
    inner.set_margin_end(16);
    outer.append(&inner);
    outer
}

pub(super) fn content(card: &gtk::Box) -> gtk::Box {
    card.first_child().unwrap().downcast().unwrap()
}

pub(super) fn heading(value: &str) -> gtk::Label {
    let label = text(value);
    label.add_css_class("heading");
    label
}

#[derive(Clone)]
pub(super) struct VersionMetadata {
    pub(super) size: gtk::Label,
    pub(super) modified: gtk::Label,
    details: gtk::Label,
    technical: gtk::Expander,
}

impl VersionMetadata {
    pub(super) fn set(&self, version: &ConflictVersion, other: &ConflictVersion) {
        fn differs<T: PartialEq>(value: Option<T>, other: Option<T>) -> bool {
            value
                .zip(other)
                .is_some_and(|(value, other)| value != other)
        }

        let size_differs = differs(version.size, other.size);
        let size = version.size.map(|size| {
            gtk::glib::format_size_full(
                size,
                if size_differs {
                    gtk::glib::FormatSizeFlags::LONG_FORMAT
                } else {
                    gtk::glib::FormatSizeFlags::DEFAULT
                },
            )
        });
        let modified_differs = differs(version.modified_at, other.modified_at);
        let modified = version.modified_at.and_then(|instant| {
            gtk::glib::DateTime::from_unix_utc(instant.unix_millis.div_euclid(1000))
                .and_then(|date| date.to_local())
                .and_then(|date| date.format("%x %X"))
                .ok()
                .map(|date| {
                    if modified_differs && instant.unix_millis.rem_euclid(1000) != 0 {
                        format!("{date}.{:03}", instant.unix_millis.rem_euclid(1000))
                    } else {
                        date.to_string()
                    }
                })
        });
        for (label, value, differs) in [
            (&self.size, size.as_deref(), size_differs),
            (&self.modified, modified.as_deref(), modified_differs),
        ] {
            label.set_label(value.unwrap_or(&gettext("Unavailable")));
            label.remove_css_class("accent");
            label.remove_css_class("heading");
            label.remove_css_class("dim-label");
            if value.is_none() {
                label.add_css_class("dim-label");
            } else if differs {
                label.add_css_class("accent");
                label.add_css_class("heading");
            }
        }

        let mut details = Vec::new();
        if let Some(number) = version.provider_version {
            details.push(gettext("Version {version}").replace("{version}", &number.to_string()));
        }
        if let Some(checksum) = &version.checksum {
            details.push(format!("{} {}", checksum.algorithm, checksum.value));
        }
        self.details.set_label(&details.join("\n"));
        self.technical.set_expanded(false);
        self.technical.set_visible(!details.is_empty());
    }
}

pub(super) fn version(title: &str, icon: &str) -> (gtk::Box, VersionMetadata) {
    let card = card();
    let body = content(&card);
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    header.append(&gtk::Image::from_icon_name(icon));
    header.append(&heading(title));
    body.append(&header);
    body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

    let size = version_field(&body, &gettext("Size"));
    let modified = version_field(&body, &gettext("Last modified"));
    let details = text("");
    details.set_selectable(true);
    let technical = gtk::Expander::new(Some(&gettext("Technical details")));
    technical.set_child(Some(&details));
    body.append(&technical);
    (
        card,
        VersionMetadata {
            size,
            modified,
            details,
            technical,
        },
    )
}

fn version_field(body: &gtk::Box, title: &str) -> gtk::Label {
    let field = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let caption = text(title);
    caption.add_css_class("dim-label");
    let value = text("");
    value.set_selectable(true);
    field.append(&caption);
    field.append(&value);
    body.append(&field);
    value
}

pub(super) fn option(
    title: &str,
    subtitle: &str,
    group: Option<&gtk::CheckButton>,
) -> (adw::ActionRow, gtk::CheckButton) {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .title_lines(0)
        .subtitle_lines(0)
        .build();
    row.set_use_markup(false);
    let check = gtk::CheckButton::new();
    check.set_group(group);
    check.update_property(&[gtk::accessible::Property::Label(title)]);
    check.set_valign(gtk::Align::Center);
    row.add_prefix(&check);
    row.set_activatable_widget(Some(&check));
    (row, check)
}

pub(super) fn notice() -> (gtk::Box, gtk::Label) {
    let card = card();
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
    icon.set_valign(gtk::Align::Start);
    icon.add_css_class("warning");
    row.append(&icon);
    let message = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let reason = heading("");
    message.append(&reason);
    message.append(&text(&gettext(
        "Original contents are preserved in recovery copies before replacement.",
    )));
    row.append(&message);
    content(&card).append(&row);
    (card, reason)
}
