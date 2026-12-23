//! Functional health presentation without Engine dependencies.
use adw::{gtk, prelude::*};
use std::{cell::Cell, rc::Rc};

use crate::services::sync_presentation::{self, Tone};
use crate::ui::dashboard::presentation::health::models::SyncHealth;
use drivesync_engine::PauseReason;

type Shown = (SyncHealth, Option<PauseReason>);

/// A native row whose owner supplies both health and the action for actionable states.
#[derive(Clone)]
pub(in crate::ui::dashboard) struct SyncStatusCard {
    pub(in crate::ui::dashboard) widget: adw::PreferencesGroup,
    row: adw::ActionRow,
    icon: gtk::Image,
    arrow: gtk::Image,
    health: Rc<Cell<Option<Shown>>>,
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
            health: Rc::new(Cell::new(None)),
        }
    }

    /// Renders the shared Home presentation of health and automatic pause.
    pub(in crate::ui::dashboard) fn update(&self, health: SyncHealth, paused: Option<PauseReason>) {
        if self.health.replace(Some((health, paused))) == Some((health, paused)) {
            return;
        }
        let status = sync_presentation::home(health, paused);
        self.row.set_title(&status.title);
        self.row.set_subtitle(&status.description);
        self.row.set_tooltip_text(Some(&status.description));
        self.icon.set_icon_name(Some(status.icon));
        set_tone(&self.icon, status.tone);
        self.arrow.set_visible(status.actionable);
        self.row.set_activatable(status.actionable);
    }

    /// Notify the owner only for the health states that report a problem.
    pub(in crate::ui::dashboard) fn connect_activated(
        &self,
        callback: impl Fn(SyncHealth) + 'static,
    ) {
        let health = self.health.clone();
        self.row.connect_activated(move |_| {
            if let Some((
                value @ (SyncHealth::Stalled | SyncHealth::Pending | SyncHealth::NeedsAttention),
                _,
            )) = health.get()
            {
                callback(value);
            }
        });
    }

    /// Create an updater that does not keep the widget alive.
    pub(in crate::ui::dashboard) fn weak_updater(
        &self,
    ) -> impl Fn(SyncHealth, Option<PauseReason>) -> bool + 'static {
        let widget = self.widget.downgrade();
        let row = self.row.downgrade();
        let icon = self.icon.downgrade();
        let arrow = self.arrow.downgrade();
        let health = self.health.clone();
        move |value, paused| {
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
                health: health.clone(),
            }
            .update(value, paused);
            true
        }
    }
}

/// Replaces the tone style class of a status icon.
pub(in crate::ui::dashboard) fn set_tone(icon: &gtk::Image, tone: Tone) {
    for tone in [Tone::Success, Tone::Warning] {
        if let Some(class) = tone.style_class() {
            icon.remove_css_class(class);
        }
    }
    if let Some(class) = tone.style_class() {
        icon.add_css_class(class);
    }
}

#[cfg(test)]
mod tests;
