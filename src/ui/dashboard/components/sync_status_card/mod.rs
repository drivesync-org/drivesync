//! Shared dashboard synchronization status row.
use adw::{gtk, prelude::*};
use drivesync_engine::sync_view::Summary;
use gettextrs::gettext;
use std::{cell::Cell, rc::Rc};

use crate::ui::dashboard::presentation::health::models::presentation;

/// A native row whose owner supplies the summary and the action for actionable states.
#[derive(Clone)]
pub(in crate::ui::dashboard) struct SyncStatusCard {
    pub(in crate::ui::dashboard) widget: adw::PreferencesGroup,
    row: adw::ActionRow,
    icon: gtk::Image,
    arrow: gtk::Image,
    state: Rc<Cell<Option<(Summary, bool)>>>,
}

impl SyncStatusCard {
    pub(in crate::ui::dashboard) fn new() -> Self {
        let widget = adw::PreferencesGroup::new();
        let row = adw::ActionRow::builder().use_markup(false).build();
        row.set_title_lines(1);
        row.set_subtitle_lines(1);
        row.set_widget_name("sync-health-card");
        let icon = gtk::Image::new();
        icon.set_pixel_size(24);
        let arrow = gtk::Image::from_icon_name("go-next-symbolic");
        arrow.add_css_class("dim-label");
        row.add_prefix(&icon);
        row.add_suffix(&arrow);
        widget.add(&row);
        Self {
            widget,
            row,
            icon,
            arrow,
            state: Rc::new(Cell::new(None)),
        }
    }

    pub(in crate::ui::dashboard) fn update(&self, summary: Summary, actionable: bool) {
        if self.state.replace(Some((summary, actionable))) == Some((summary, actionable)) {
            return;
        }
        let (title, icon, style) = presentation(summary);
        self.row.set_title(&title);
        self.row.set_tooltip_text(
            actionable
                .then(|| gettext("View synchronization problems"))
                .as_deref(),
        );
        self.icon.set_icon_name(Some(icon));
        self.icon.remove_css_class("success");
        self.icon.remove_css_class("warning");
        if !style.is_empty() {
            self.icon.add_css_class(style);
        }
        self.arrow.set_visible(actionable);
        self.row.set_activatable(actionable);
    }

    /// Open problem details when review is available.
    pub(in crate::ui::dashboard) fn connect_activated(&self, callback: impl Fn() + 'static) {
        let state = self.state.clone();
        self.row.connect_activated(move |_| {
            if state.get().is_some_and(|(_, actionable)| actionable) {
                callback();
            }
        });
    }

    /// Create an updater that does not keep the widget alive.
    pub(in crate::ui::dashboard) fn weak_updater(
        &self,
    ) -> impl Fn(Summary, bool) -> bool + 'static {
        let widget = self.widget.downgrade();
        let row = self.row.downgrade();
        let icon = self.icon.downgrade();
        let arrow = self.arrow.downgrade();
        let state = self.state.clone();
        move |summary, actionable| {
            let (Some(widget), Some(row), Some(icon), Some(arrow)) = (
                widget.upgrade(),
                row.upgrade(),
                icon.upgrade(),
                arrow.upgrade(),
            ) else {
                return false;
            };
            Self {
                widget,
                row,
                icon,
                arrow,
                state: state.clone(),
            }
            .update(summary, actionable);
            true
        }
    }
}

#[cfg(test)]
mod tests;
