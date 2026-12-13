//! Read-only presentation of active and confirmed operations for one or all accounts.
use crate::ui::dashboard::{
    components::sync_operations_group::SyncOperationRow,
    presentation::operations as operations_adapter,
};
use adw::{gtk, prelude::*};
use drivesync_engine::{AccountId, RecentActivity, RecentActivityKind};
use gettextrs::{gettext, ngettext};
use std::{cell::RefCell, rc::Rc};

/// A confirmed activity, optionally attributed to the account that produced it.
#[derive(Clone, PartialEq, Eq)]
pub(in crate::ui::dashboard) struct RecentActivityEntry {
    pub(in crate::ui::dashboard) account: Option<AccountId>,
    pub(in crate::ui::dashboard) account_name: Option<String>,
    pub(in crate::ui::dashboard) activity: RecentActivity,
}

impl RecentActivityEntry {
    /// Scopes an entry to the single account shown by the account dashboard.
    pub(in crate::ui::dashboard) fn account(activity: RecentActivity) -> Self {
        Self {
            account: None,
            account_name: None,
            activity,
        }
    }
}

enum Row {
    Operation(operations_adapter::OperationId, Box<SyncOperationRow>),
    Activity(RecentActivityEntry, adw::ActionRow),
}

impl Row {
    fn widget(&self) -> &gtk::ListBoxRow {
        match self {
            Self::Operation(_, row) => &row.widget,
            Self::Activity(_, row) => row.upcast_ref(),
        }
    }
}

#[derive(Clone)]
pub(in crate::ui::dashboard) struct RecentActivityList {
    pub(in crate::ui::dashboard) widget: adw::PreferencesGroup,
    list: gtk::ListBox,
    state: adw::StatusPage,
    spinner: adw::Spinner,
    rows: Rc<RefCell<Vec<Row>>>,
}

impl RecentActivityList {
    pub(in crate::ui::dashboard) fn new() -> Self {
        let widget = adw::PreferencesGroup::builder()
            .title(gettext("Recent activity"))
            .visible(false)
            .build();
        widget.set_widget_name("dashboard-recent-activity");
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        let state = adw::StatusPage::builder()
            .icon_name("document-open-recent-symbolic")
            .css_classes(["compact"])
            .build();
        let spinner = adw::Spinner::new();
        spinner.set_size_request(24, 24);
        spinner.set_visible(false);
        spinner.set_halign(gtk::Align::Center);
        widget.add(&spinner);
        widget.add(&list);
        widget.add(&state);
        Self {
            widget,
            list,
            state,
            spinner,
            rows: Rc::default(),
        }
    }

    pub(in crate::ui::dashboard) fn loading(&self) {
        self.widget.set_visible(true);
        self.spinner.set_visible(true);
        self.state.set_visible(self.rows.borrow().is_empty());
        self.state.set_title(&gettext("Loading recent activity…"));
        self.state.set_description(None);
    }

    pub(in crate::ui::dashboard) fn unavailable(&self) {
        self.show(None, &[], gtk::glib::real_time() / 1000);
        self.state
            .set_title(&gettext("Recent activity is temporarily unavailable"));
    }

    pub(in crate::ui::dashboard) fn clear(&self) {
        self.spinner.set_visible(false);
        self.widget.set_visible(false);
        self.clear_rows();
    }

    pub(in crate::ui::dashboard) fn use_sidebar_style(&self) {
        self.widget.set_title("");
        self.list.remove_css_class("boxed-list");
        self.list.add_css_class("navigation-sidebar");
    }

    fn clear_rows(&self) {
        self.rows.borrow_mut().clear();
        while let Some(row) = self.list.first_child() {
            self.list.remove(&row);
        }
    }

    pub(in crate::ui::dashboard) fn show(
        &self,
        activities: Option<&[RecentActivityEntry]>,
        operations: &[operations_adapter::Operation],
        now_ms: i64,
    ) {
        self.spinner.set_visible(false);
        let mut rows = self.rows.borrow_mut();
        let mut previous = std::mem::take(&mut *rows);
        let mut current = Vec::with_capacity(
            operations.len() + activities.map_or(0, <[RecentActivityEntry]>::len),
        );
        for operation in operations {
            let row = take_operation(&mut previous, &operation.id)
                .unwrap_or_else(|| Box::new(SyncOperationRow::new()));
            row.update(&operation.data);
            current.push(Row::Operation(operation.id.clone(), row));
        }
        let retained: Vec<_> = if activities.is_none() {
            previous
                .iter()
                .filter_map(|row| match row {
                    Row::Activity(entry, _) => Some(entry.clone()),
                    _ => None,
                })
                .collect()
        } else {
            Vec::new()
        };
        for activity in activities.unwrap_or(&retained) {
            let row = take_activity(&mut previous, activity)
                .unwrap_or_else(|| activity_row(activity, now_ms));
            let subtitle = activity_row_subtitle(activity, now_ms);
            if row.subtitle().as_deref() != Some(subtitle.as_str()) {
                row.set_subtitle(&subtitle);
            }
            current.push(Row::Activity(activity.clone(), row));
        }
        for row in previous {
            self.list.remove(row.widget());
        }
        for (index, row) in current.iter().enumerate() {
            let widget = row.widget();
            if widget.index() != index as i32 || widget.parent().is_none() {
                if widget.parent().is_some() {
                    self.list.remove(widget);
                }
                self.list.insert(widget, index as i32);
            }
        }
        let empty = current.is_empty();
        *rows = current;
        self.list.set_visible(!empty);
        self.state.set_visible(empty || activities.is_none());
        if empty || activities.is_none() {
            self.state.set_title(&gettext(if activities.is_some() {
                "No recent activity"
            } else {
                "Recent activity could not be loaded"
            }));
            self.state.set_description(
                activities
                    .is_none()
                    .then(|| gettext("Previously loaded activity is shown when available."))
                    .as_deref(),
            );
        }
        self.widget.set_visible(true);
    }
}

fn take_operation(
    rows: &mut Vec<Row>,
    id: &operations_adapter::OperationId,
) -> Option<Box<SyncOperationRow>> {
    let position = rows
        .iter()
        .position(|row| matches!(row, Row::Operation(other, _) if other == id))?;
    match rows.remove(position) {
        Row::Operation(_, row) => Some(row),
        Row::Activity(..) => None,
    }
}

fn take_activity(rows: &mut Vec<Row>, activity: &RecentActivityEntry) -> Option<adw::ActionRow> {
    let position = rows
        .iter()
        .position(|row| matches!(row, Row::Activity(entry, _) if entry == activity))?;
    match rows.remove(position) {
        Row::Activity(_, row) => Some(row),
        Row::Operation(..) => None,
    }
}

fn activity_row(activity: &RecentActivityEntry, now_ms: i64) -> adw::ActionRow {
    use RecentActivityKind::*;
    let (icon, color) = match activity.activity.kind {
        Upload => ("go-up-symbolic", "accent"),
        Materialize => ("folder-download-symbolic", "success"),
        Download => ("go-down-symbolic", "success"),
        Update => ("view-refresh-symbolic", "accent"),
        Rename => ("document-edit-symbolic", "accent"),
        Move => ("folder-symbolic", "accent"),
        Trash => ("user-trash-symbolic", "dim-label"),
        CreateFolder => ("folder-new-symbolic", "accent"),
        ProjectShortcut => ("insert-link-symbolic", "accent"),
    };
    let row = adw::ActionRow::builder()
        .title_lines(1)
        .subtitle_lines(2)
        .build();
    row.set_use_markup(false);
    row.set_title(&activity.activity.name);
    row.set_subtitle(&activity_row_subtitle(activity, now_ms));
    let operation = gtk::Image::from_icon_name(icon);
    operation.add_css_class(color);
    row.add_prefix(&operation);
    if let Some(size) = activity.activity.size {
        let size = gtk::Label::new(Some(&gtk::glib::format_size(size)));
        size.add_css_class("dim-label");
        row.add_suffix(&size);
    }
    row
}

fn activity_row_subtitle(activity: &RecentActivityEntry, now_ms: i64) -> String {
    let action = gettext(match activity.activity.kind {
        RecentActivityKind::Upload => "Uploaded",
        RecentActivityKind::Materialize => "Downloaded at your request",
        RecentActivityKind::Download => "Downloaded",
        RecentActivityKind::Update => "Updated",
        RecentActivityKind::Rename => "Renamed automatically",
        RecentActivityKind::Move => "Moved",
        RecentActivityKind::Trash => "Moved to trash",
        RecentActivityKind::CreateFolder => "Folder created",
        RecentActivityKind::ProjectShortcut => "Shortcut synchronized",
    });
    let time = relative_time(now_ms.saturating_sub(activity.activity.confirmed_at.unix_millis));
    match activity.account_name.as_deref() {
        Some(account) => format!("{action} • {account} • {time}"),
        None => format!("{action} • {time}"),
    }
}

fn relative_time(elapsed_ms: i64) -> String {
    let minutes = elapsed_ms / 60_000;
    let (singular, plural, count) = match minutes {
        ..=0 => return gettext("Just now"),
        1..=59 => ("{count} minute ago", "{count} minutes ago", minutes),
        60..=1439 => ("{count} hour ago", "{count} hours ago", minutes / 60),
        _ => ("{count} day ago", "{count} days ago", minutes / 1440),
    };
    ngettext(singular, plural, u32::try_from(count).unwrap_or(u32::MAX))
        .replace("{count}", &count.to_string())
}

#[cfg(test)]
mod tests;
