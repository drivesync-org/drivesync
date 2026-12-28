//! Discreet notice at the bottom of the dashboard while Flatpak limits a synchronized
//! folder. It leads to Preferences, where the limit and its solution are explained.
use crate::{client::EngineClient, services::sync_health::SyncHealth};
use adw::{gtk, prelude::*};
use gettextrs::gettext;
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

/// Folders and accounts change rarely, while the state is published many times a second.
const RECHECK: Duration = Duration::from_secs(30);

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

    /// Looks for limited folders once everything is synchronized: before that, the user is
    /// still following the first synchronization. The notice then stays until solved.
    pub(in crate::ui::dashboard) fn observer(
        &self,
        engine: Option<EngineClient>,
    ) -> impl Fn(SyncHealth) + 'static {
        let widget = self.widget.downgrade();
        let checked = self.checked.clone();
        move |health| {
            let due = checked.get().is_none_or(|last| last.elapsed() >= RECHECK);
            let Some(engine) = engine
                .clone()
                .filter(|_| due && health == SyncHealth::Healthy)
            else {
                return;
            };
            checked.set(Some(Instant::now()));
            let widget = widget.clone();
            gtk::glib::spawn_future_local(async move {
                let limited = crate::ui::preferences::limited_folders(&engine).await;
                if let Some(widget) = widget.upgrade() {
                    widget.set_revealed(!limited.is_empty());
                }
            });
        }
    }
}
