//! Home account summaries, independent of Engine and navigation.
use crate::ui::dashboard::presentation::health::models::*;
use adw::{gtk, prelude::*};
use gettextrs::gettext;
use std::{cell::RefCell, collections::HashMap, rc::Rc};

mod row;
use row::AccountHealthRow;
type Rows = Rc<RefCell<HashMap<String, AccountHealthRow>>>;

pub(in crate::ui::dashboard) struct AccountsGroup {
    pub(in crate::ui::dashboard) widget: gtk::Box,
    list: gtk::ListBox,
    empty: adw::StatusPage,
    unavailable: adw::Banner,
    spinner: adw::Spinner,
    rows: Rows,
}

impl AccountsGroup {
    pub(in crate::ui::dashboard) fn new(navigate: impl Fn(&str) + 'static) -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let title = gtk::Label::builder()
            .label(gettext("My accounts"))
            .xalign(0.0)
            .css_classes(["heading"])
            .build();
        widget.append(&title);
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .activate_on_single_click(true)
            .css_classes(["boxed-list"])
            .build();
        let rows: Rows = Rc::default();
        list.connect_row_activated({
            let rows = Rc::downgrade(&rows);
            move |_, activated| {
                let id = rows.upgrade().and_then(|rows| {
                    rows.borrow()
                        .iter()
                        .find(|(_, row)| row.widget == *activated)
                        .map(|(id, _)| id.clone())
                });
                if let Some(id) = id {
                    navigate(&id);
                }
            }
        });
        list.set_widget_name("account-health-list");
        list.set_visible(false);
        let empty = adw::StatusPage::builder()
            .icon_name("avatar-default-symbolic")
            .title(gettext("No accounts are linked."))
            .visible(false)
            .build();
        let unavailable = adw::Banner::new(&gettext("Accounts are temporarily unavailable"));
        let loading = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let spinner = adw::Spinner::new();
        loading.append(&spinner);
        loading.append(&gtk::Label::new(Some(&gettext("Loading accounts…"))));
        widget.append(&unavailable);
        widget.append(&loading);
        widget.append(&list);
        widget.append(&empty);
        Self {
            widget,
            list,
            empty,
            unavailable,
            spinner,
            rows,
        }
    }

    pub(in crate::ui::dashboard) fn weak_unavailable(&self) -> impl Fn() + 'static {
        let banner = self.unavailable.downgrade();
        let empty = self.empty.downgrade();
        let spinner = self.spinner.downgrade();
        move || {
            if let Some(banner) = banner.upgrade() {
                banner.set_revealed(true);
            }
            if let Some(empty) = empty.upgrade() {
                empty.set_visible(false);
            }
            if let Some(spinner) = spinner.upgrade() {
                if let Some(loading) = spinner.parent() {
                    loading.set_visible(false);
                }
            }
        }
    }

    /// Apply a complete ordered account roster; absent identities remove their rows.
    /// Returns false when the target widgets no longer exist.
    pub(in crate::ui::dashboard) fn weak_updater(
        &self,
    ) -> impl Fn(Vec<AccountHealthData>) -> bool + 'static {
        let widget = self.widget.downgrade();
        let list = self.list.downgrade();
        let empty = self.empty.downgrade();
        let unavailable = self.unavailable.downgrade();
        let spinner = self.spinner.downgrade();
        let rows = self.rows.clone();
        move |snapshot| {
            let (Some(widget), Some(list), Some(empty), Some(unavailable), Some(spinner)) = (
                widget.upgrade(),
                list.upgrade(),
                empty.upgrade(),
                unavailable.upgrade(),
                spinner.upgrade(),
            ) else {
                return false;
            };
            Self {
                widget,
                list,
                empty,
                unavailable,
                spinner,
                rows: rows.clone(),
            }
            .update(snapshot);
            true
        }
    }

    fn update(&self, snapshot: Vec<AccountHealthData>) {
        let mut rows = self.rows.borrow_mut();
        let ids: std::collections::HashSet<_> =
            snapshot.iter().map(|data| data.id.as_str()).collect();
        rows.retain(|id, row| {
            if ids.contains(id.as_str()) {
                true
            } else {
                self.list.remove(&row.widget);
                false
            }
        });
        for (index, data) in snapshot.into_iter().enumerate() {
            let id = data.id.clone();
            let row = rows.entry(id.clone()).or_insert_with(|| {
                let row = AccountHealthRow::new(data.clone());
                self.list.insert(&row.widget, index as i32);
                row
            });
            row.update(data);
            if row.widget.index() != index as i32 {
                self.list.remove(&row.widget);
                self.list.insert(&row.widget, index as i32);
            }
        }
        self.unavailable.set_revealed(false);
        if let Some(loading) = self.spinner.parent() {
            loading.set_visible(false);
        }
        self.empty.set_visible(rows.is_empty());
        self.list.set_visible(!rows.is_empty());
    }
}

#[cfg(test)]
mod tests;
