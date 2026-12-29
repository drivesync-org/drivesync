//! Discreet notice at the bottom of the dashboard while Flatpak limits a synchronized
//! folder. It leads to Preferences, where the limit and its solution are explained.
use crate::{client::EngineClient, services::sync_health::SyncHealth};
use adw::{gtk, prelude::*};
use drivesync_engine::sync_view::EngineView;
use gettextrs::gettext;
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

/// Folders and accounts change rarely, while the state is published many times a second.
const RECHECK: Duration = Duration::from_secs(30);
/// The first synchronization has brief rests between its steps.
const REST: Duration = Duration::from_secs(10);

pub(in crate::ui::dashboard) struct AccessNotice {
    pub(in crate::ui::dashboard) widget: adw::Banner,
    checked: Rc<Cell<Option<Instant>>>,
}

impl AccessNotice {
    pub(in crate::ui::dashboard) fn new() -> Self {
        let widget = adw::Banner::builder()
            .title(gettext("Some folders take longer to notice changes."))
            .button_label(gettext("See How to Solve"))
            .build();
        widget.set_widget_name("dashboard-folder-access-banner");
        widget.connect_button_clicked(|banner| {
            let _ = banner.activate_action("app.folder-access", None);
        });
        Self {
            widget,
            checked: Rc::default(),
        }
    }

    /// Looks for limited folders once the synchronization settles: before that, the user is
    /// still following the first synchronization. The notice then stays until solved.
    pub(in crate::ui::dashboard) fn observer(
        &self,
        engine: Option<EngineClient>,
    ) -> impl Fn(SyncHealth) + 'static {
        let widget = self.widget.downgrade();
        let checked = self.checked.clone();
        let resting = Rc::new(Cell::new(None::<Instant>));
        move |health| {
            let Some(engine) = engine
                .clone()
                .filter(|engine| settled(health, &engine.synchronization_view()))
            else {
                resting.set(None);
                return;
            };
            let due = checked.get().is_none_or(|last| last.elapsed() >= RECHECK);
            if !due || resting.get().is_some() {
                return;
            }
            let since = Some(Instant::now());
            resting.set(since);
            let (widget, checked, resting) = (widget.clone(), checked.clone(), resting.clone());
            gtk::glib::spawn_future_local(async move {
                gtk::glib::timeout_future(REST).await;
                // Any work meanwhile starts the wait again, at the next state published.
                if resting.get() != since {
                    return;
                }
                resting.set(None);
                checked.set(Some(Instant::now()));
                let limited = crate::ui::preferences::limited_folders(&engine).await;
                if let Some(widget) = widget.upgrade() {
                    widget.set_revealed(!limited.is_empty());
                }
            });
        }
    }
}

/// Only work in progress hides the notice, not what waits for a decision of the user.
fn settled(health: SyncHealth, view: &EngineView) -> bool {
    let first = view.accounts.values().any(|account| {
        let root = account.root.as_ref();
        root.is_some_and(|root| root.initial.is_some())
    });
    !first && rests(health, view.working_accounts > 0)
}

fn rests(health: SyncHealth, working: bool) -> bool {
    match health {
        SyncHealth::Healthy => true,
        SyncHealth::Pending | SyncHealth::Stalled => !working,
        SyncHealth::Checking | SyncHealth::NeedsAttention => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_decision_does_not_hide_the_notice() {
        assert!(rests(SyncHealth::Healthy, true));
        assert!(rests(SyncHealth::Pending, false));
        assert!(!rests(SyncHealth::Pending, true));
        assert!(!rests(SyncHealth::Checking, false));
        assert!(!rests(SyncHealth::NeedsAttention, false));
    }
}
