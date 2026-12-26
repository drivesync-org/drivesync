//! What the user needs about synchronization: items found on Drive and items synchronized.
use crate::ui::dashboard::presentation::{activities::*, operations::format::number};
use adw::{gtk, prelude::*};
use drivesync_engine::sync_view::Unit;
use gettextrs::{gettext, ngettext};
use std::{cell::Cell, rc::Rc};

/// Explains a missing count: items that need attention hold back the check of the whole root.
fn unknown(blocked: bool) -> String {
    if blocked {
        gettext("Waiting for the items that need attention")
    } else {
        gettext("Waiting for the first check")
    }
}

fn detail(data: ActivityData, blocked: bool) -> String {
    let Some(count) = data.count else {
        return unknown(blocked);
    };
    let n = u32::try_from(count.value).unwrap_or(u32::MAX);
    let text = match count.unit {
        Unit::EntriesVisited => ngettext("{count} item visited", "{count} items visited", n),
        Unit::EntriesCompleted => ngettext("{count} item processed", "{count} items processed", n),
        Unit::ItemsChecked => ngettext("{count} item checked", "{count} items checked", n),
        Unit::ItemsCollected => ngettext("{count} item found", "{count} items found", n),
        Unit::Items => ngettext("{count} item", "{count} items", n),
        Unit::Analyses => ngettext(
            "{count} analysis performed",
            "{count} analyses performed",
            n,
        ),
        _ => return gettext("Information unavailable"),
    }
    .replace("{count}", &number(count.value));
    if data.partial {
        gettext("Partial: {count}").replace("{count}", &text)
    } else {
        text
    }
}

fn synchronized_detail(data: Synchronized) -> String {
    let Some((done, total)) = data.count else {
        return unknown(data.blocked);
    };
    let n = u32::try_from(total).unwrap_or(u32::MAX);
    if total > 0 && done >= total && !data.partial && data.status == ActivityStatus::Idle {
        return ngettext(
            "All up to date: {total} item synchronized",
            "All up to date: {total} items synchronized",
            n,
        )
        .replace("{total}", &number(total));
    }
    let text = ngettext("{done} of {total} item", "{done} of {total} items", n)
        .replace("{done}", &number(done))
        .replace("{total}", &number(total));
    if data.partial {
        gettext("Partial: {count}").replace("{count}", &text)
    } else {
        text
    }
}

#[derive(Clone)]
struct ActivityRow {
    row: adw::ActionRow,
    indicator: gtk::Stack,
    image: gtk::Image,
    spinner: gtk::Spinner,
    last: Rc<Cell<Option<ActivityStatus>>>,
}
impl ActivityRow {
    /// `icons` are names in order of preference.
    fn new(title: &str, icons: &[&str]) -> Self {
        let row = adw::ActionRow::builder()
            .title(title)
            .use_markup(false)
            .title_lines(1)
            .subtitle_lines(1)
            .build();
        row.add_prefix(&gtk::Image::from_gicon(&gtk::gio::ThemedIcon::from_names(
            icons,
        )));
        let indicator = gtk::Stack::new();
        indicator.set_valign(gtk::Align::Center);
        indicator.set_size_request(16, 16);
        let image = gtk::Image::new();
        image.set_pixel_size(16);
        let spinner = gtk::Spinner::new();
        spinner.add_css_class("accent");
        indicator.add_named(&image, Some("image"));
        indicator.add_named(&spinner, Some("spinner"));
        row.add_suffix(&indicator);
        Self {
            row,
            indicator,
            image,
            spinner,
            last: Rc::default(),
        }
    }
    fn render(&self, text: &str, status: ActivityStatus) {
        subtitle(&self.row, text);
        if self.row.tooltip_text().as_deref() != Some(text) {
            self.row.set_tooltip_text(Some(text));
        }
        if self.last.replace(Some(status)) == Some(status) {
            return;
        }
        let (icon, label, style) = match status {
            ActivityStatus::Unknown => (
                "emoji-recent-symbolic",
                gettext("Waiting for activity information"),
                "dim-label",
            ),
            ActivityStatus::Idle => (
                "object-select-symbolic",
                gettext("Activity completed"),
                "success",
            ),
            ActivityStatus::Running => ("", gettext("Activity in progress"), "accent"),
            ActivityStatus::Interrupted => (
                "dialog-warning-symbolic",
                gettext("Activity interrupted or blocked"),
                "warning",
            ),
        };
        let running = status == ActivityStatus::Running;
        self.spinner.set_spinning(running);
        if !running {
            self.image.set_icon_name(Some(icon));
        }
        for class in ["dim-label", "success", "warning"] {
            self.image.remove_css_class(class);
        }
        if !running {
            self.image.add_css_class(style);
        }
        self.indicator
            .set_visible_child_name(if running { "spinner" } else { "image" });
        self.indicator.set_tooltip_text(Some(&label));
        self.indicator
            .update_property(&[gtk::accessible::Property::Label(&label)]);
        self.image
            .update_property(&[gtk::accessible::Property::Label(&label)]);
        self.spinner
            .update_property(&[gtk::accessible::Property::Label(&label)]);
    }
}

#[derive(Clone)]
pub(in crate::ui::dashboard) struct SyncActivitiesGroup {
    pub(in crate::ui::dashboard) widget: adw::PreferencesGroup,
    remote: ActivityRow,
    synchronized: ActivityRow,
}
impl SyncActivitiesGroup {
    pub(in crate::ui::dashboard) fn new() -> Self {
        let widget = adw::PreferencesGroup::builder()
            .title(gettext("Synchronization activities"))
            .build();
        let remote = ActivityRow::new(
            &gettext("Files on Drive"),
            // Breeze draws the second one as a solid shape and has the first one instead.
            &["cloudstatus-symbolic", "weather-overcast-symbolic"],
        );
        let synchronized =
            ActivityRow::new(&gettext("Synchronized files"), &["object-select-symbolic"]);
        widget.add(&remote.row);
        widget.add(&synchronized.row);
        let group = Self {
            widget,
            remote,
            synchronized,
        };
        group.update(&Overview::default());
        group
    }
    /// Names the service of the accounts these activities belong to.
    pub(in crate::ui::dashboard) fn set_accounts(&self, accounts: &[drivesync_engine::Account]) {
        self.remote
            .row
            .set_title(&crate::services::service_name::shared(
                gettext("Files on Drive"),
                gettext("Files in the cloud"),
                accounts,
            ));
    }
    /// Activity completion is not evidence of functional convergence.
    pub(in crate::ui::dashboard) fn update(&self, data: &Overview) {
        self.remote.render(
            &detail(data.remote, data.synchronized.blocked),
            data.remote.status,
        );
        self.synchronized.render(
            &synchronized_detail(data.synchronized),
            data.synchronized.status,
        );
    }
}

#[cfg(test)]
mod tests;

fn subtitle(row: &adw::ActionRow, text: &str) {
    if row.subtitle().as_deref().unwrap_or("") != text {
        row.set_subtitle(text);
    }
}
