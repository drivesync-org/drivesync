//! Discreet donation suggestion at the bottom of Home. `AdwBanner` has a single
//! button, so it cannot offer both the donation page and a way to dismiss it.
use crate::services::{outreach::Outreach, sync_health::SyncHealth};
use adw::{gtk, prelude::*};
use gettextrs::gettext;
use std::{cell::RefCell, rc::Rc, time::SystemTime};

pub(in crate::ui::dashboard) struct SupportBanner {
    pub(in crate::ui::dashboard) widget: gtk::Revealer,
    state: Rc<RefCell<Outreach>>,
}

impl SupportBanner {
    pub(in crate::ui::dashboard) fn new() -> Self {
        let bar = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .css_classes(["toolbar"])
            .build();
        bar.append(
            &gtk::Label::builder()
                .label(gettext("Enjoying DriveSync? Help keep the project going."))
                .wrap(true)
                .xalign(0.0)
                .hexpand(true)
                .margin_start(6)
                .build(),
        );
        let support = gtk::Button::builder()
            .label(gettext("Support"))
            .tooltip_text(gettext("Open the donations page in your browser"))
            .valign(gtk::Align::Center)
            .css_classes(["raised"])
            .build();
        support.set_widget_name("dashboard-support-open");
        bar.append(&support);
        let dismiss = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text(gettext("Don't show again"))
            .valign(gtk::Align::Center)
            .build();
        dismiss.set_widget_name("dashboard-support-dismiss");
        bar.append(&dismiss);
        let widget = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideUp)
            .child(&bar)
            .build();
        widget.set_widget_name("dashboard-support-banner");
        let banner = Self {
            widget,
            state: Rc::new(RefCell::new(Outreach::load())),
        };
        support.connect_clicked({
            let answer = banner.answer();
            move |button| {
                crate::ui::components::open_uri(button, crate::core::build_info::DONATION_URL);
                answer();
            }
        });
        dismiss.connect_clicked({
            let answer = banner.answer();
            move |_| answer()
        });
        banner
    }

    /// Either button settles the suggestion for good.
    fn answer(&self) -> impl Fn() + 'static {
        let widget = self.widget.downgrade();
        let state = self.state.clone();
        move || {
            let mut state = state.borrow_mut();
            // The state file also belongs to the startup flow; keep its fields.
            *state = Outreach {
                donation_answered: true,
                ..Outreach::load()
            };
            state.save();
            if let Some(widget) = widget.upgrade() {
                widget.set_reveal_child(false);
            }
        }
    }

    /// Reveals the suggestion only while everything is synchronized. It then stays
    /// until answered, so that routine changes of health do not make it flicker.
    /// The observer does not keep the banner alive.
    pub(in crate::ui::dashboard) fn observer(&self) -> impl Fn(SyncHealth) + 'static {
        let widget = self.widget.downgrade();
        let state = self.state.clone();
        move |health| {
            let Some(widget) = widget.upgrade() else {
                return;
            };
            if health == SyncHealth::Healthy
                && !widget.reveals_child()
                && state.borrow_mut().donation_due(SystemTime::now())
            {
                widget.set_reveal_child(true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn button(banner: &SupportBanner, name: &str) -> gtk::Button {
        let mut child = banner.widget.child().unwrap().first_child();
        while let Some(widget) = child {
            if widget.widget_name() == name {
                return widget.downcast().unwrap();
            }
            child = widget.next_sibling();
        }
        panic!("missing {name}");
    }

    #[test]
    #[ignore = "requires an isolated GTK display and XDG configuration"]
    fn donation_suggestion_waits_for_health_and_stays_dismissed() {
        let profile = std::env::var("XDG_CONFIG_HOME").expect("isolated XDG profile required");
        assert!(profile.starts_with("/tmp/drivesync-ui-test-"));
        adw::init().unwrap();
        let banner = SupportBanner::new();
        banner.observer()(SyncHealth::Healthy);
        assert!(!banner.widget.reveals_child());
        let started = Outreach::load().first_healthy.unwrap();

        // The same user, more than a week later.
        let later = Outreach {
            website_handled: true,
            first_healthy: Some(started - 8 * 24 * 60 * 60),
            ..Default::default()
        };
        assert!(later.save());
        let banner = SupportBanner::new();
        let observe = banner.observer();
        for health in [
            SyncHealth::Checking,
            SyncHealth::Stalled,
            SyncHealth::Pending,
            SyncHealth::NeedsAttention,
        ] {
            observe(health);
            assert!(!banner.widget.reveals_child());
        }
        observe(SyncHealth::Healthy);
        assert!(banner.widget.reveals_child());
        observe(SyncHealth::Checking);
        assert!(banner.widget.reveals_child());

        button(&banner, "dashboard-support-dismiss").emit_clicked();
        assert!(!banner.widget.reveals_child());
        observe(SyncHealth::Healthy);
        assert!(!banner.widget.reveals_child());
        assert_eq!(
            Outreach::load(),
            Outreach {
                donation_answered: true,
                ..later
            }
        );
        let rebuilt = SupportBanner::new();
        rebuilt.observer()(SyncHealth::Healthy);
        assert!(!rebuilt.widget.reveals_child());
    }
}
