//! One account cursor follows the shared page.
use crate::{
    application::Context,
    ui::{
        components::folder_shortcuts::FolderShortcuts,
        dashboard::{
            components::{
                recent_activity::RecentActivityEntry, sync_activities_group::SyncActivitiesGroup,
                sync_operations_group::SyncOperationsGroup, sync_status_card::SyncStatusCard,
            },
            presentation::{
                activities::{ActivitiesTracker, OverviewTracker, REMOTE},
                health as health_adapter, operations as operations_adapter,
            },
        },
    },
};
use adw::{gtk, prelude::*};
use drivesync_engine::{Account, AccountId};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// Leads to the problems of the account, or only to what it reports without needing anything.
fn update_problem_indicator(button: &gtk::Button, view: &drivesync_engine::sync_view::AccountView) {
    let problem = view.state.attention.has_problem();
    let skipped = view
        .root
        .as_ref()
        .is_some_and(|root| root.pending.iter().any(|pending| pending.skipped()));
    let (icon, style, label) = if problem {
        (
            "dialog-warning-symbolic",
            "warning",
            gettextrs::gettext("Attention required"),
        )
    } else {
        (
            "dialog-information-symbolic",
            "dim-label",
            gettextrs::gettext("Information"),
        )
    };
    button.set_icon_name(icon);
    button.set_css_classes(&["flat", style]);
    button.set_tooltip_text(Some(&label));
    button.update_property(&[gtk::accessible::Property::Label(&label)]);
    button.set_visible(problem || skipped);
}

use crate::ui::dashboard::subscription::SubscriptionTask;

#[derive(Clone)]
pub(in crate::ui::dashboard) struct SynchronizationView {
    pub(in crate::ui::dashboard) widget: gtk::Box,
    pub(in crate::ui::dashboard) problem_indicator: gtk::Button,
    operations: SyncOperationsGroup,
    health: SyncStatusCard,
    folder_shortcuts: FolderShortcuts,
    activities: SyncActivitiesGroup,
    activity_data: Rc<RefCell<ActivitiesTracker>>,
    overview: Rc<RefCell<OverviewTracker>>,
    global_activity_data: Rc<RefCell<ActivitiesTracker>>,
    pub(in crate::ui::dashboard) history:
        crate::ui::dashboard::components::recent_activity::RecentActivityList,
    pub(in crate::ui::dashboard) history_visible: Rc<Cell<bool>>,
    history_task: Rc<SubscriptionTask>,
    global_task: Rc<SubscriptionTask>,
    task: Rc<SubscriptionTask>,
    detail: Rc<SubscriptionTask>,
    generation: Rc<Cell<u64>>,
    handler: Rc<RefCell<Option<gtk::glib::SignalHandlerId>>>,
    roster: Rc<RefCell<Vec<Account>>>,
    global: Rc<Cell<bool>>,
}
impl SynchronizationView {
    pub(in crate::ui::dashboard) fn new(
        global_activity_data: Rc<RefCell<ActivitiesTracker>>,
    ) -> Self {
        let operations = SyncOperationsGroup::new();
        let problem_indicator = gtk::Button::builder().css_classes(["flat"]).build();
        problem_indicator.set_widget_name("dashboard-sync-problems");
        problem_indicator.set_visible(false);
        let health = SyncStatusCard::new();
        let folder_shortcuts = FolderShortcuts::new();
        let activities = SyncActivitiesGroup::new();
        health.connect_activated({
            let details = problem_indicator.downgrade();
            move |_| {
                if let Some(details) = details.upgrade() {
                    details.emit_clicked();
                }
            }
        });
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 24);
        widget.append(&health.widget);
        widget.append(&folder_shortcuts.widget);
        widget.append(&activities.widget);
        widget.append(&operations.widget);
        widget.set_visible(false);
        Self {
            widget,
            problem_indicator,
            operations,
            health,
            folder_shortcuts,
            activities,
            activity_data: Rc::default(),
            overview: Rc::default(),
            global_activity_data,
            history: crate::ui::dashboard::components::recent_activity::RecentActivityList::new(),
            history_visible: Rc::default(),
            history_task: Rc::default(),
            global_task: Rc::default(),
            task: Rc::default(),
            detail: Rc::default(),
            generation: Rc::default(),
            handler: Rc::default(),
            roster: Rc::default(),
            global: Rc::default(),
        }
    }
    pub(in crate::ui::dashboard) fn set_accounts(
        &self,
        context: &Context,
        navigation: &adw::NavigationView,
        accounts: &[Account],
    ) {
        *self.roster.borrow_mut() = accounts.to_vec();
        if self.global.get() {
            self.select(context, navigation, None);
        }
    }

    fn stop(&self) {
        self.problem_indicator.set_visible(false);
        self.operations.clear();
        self.generation.set(self.generation.get().wrapping_add(1));
        self.history_task.abort();
        self.global_task.abort();
        self.history.clear();
        self.task.abort();
        self.detail.abort();
        if let Some(id) = self.handler.take() {
            self.problem_indicator.disconnect(id);
        }
    }

    pub(in crate::ui::dashboard) fn select(
        &self,
        context: &Context,
        navigation: &adw::NavigationView,
        account: Option<&Account>,
    ) {
        self.stop();
        self.folder_shortcuts
            .set_account(account, context.engine.borrow().as_ref());
        let Some(account) = account.cloned() else {
            self.global.set(true);
            self.widget.set_visible(false);
            self.activities.set_accounts(&self.roster.borrow());
            self.operations.set_accounts(&self.roster.borrow());
            self.show_global(context);
            return;
        };
        self.activities.set_accounts(std::slice::from_ref(&account));
        self.operations.set_accounts(std::slice::from_ref(&account));
        self.global.set(false);
        let Some(engine) = context.engine.borrow().clone() else {
            self.widget.set_visible(false);
            return;
        };
        let Some(mut cursor) = engine.subscribe_account_synchronization_view(&account.id) else {
            self.widget.set_visible(false);
            return;
        };
        let generation = self.generation.get();
        let history = self.history.clone();
        let task_history = self.history.clone();
        let visible = self.history_visible.clone();
        let history_visible = visible.clone();
        let task_visible = visible.clone();
        let cached = Rc::new(RefCell::new(None::<Vec<RecentActivityEntry>>));
        let history_cache = cached.clone();
        let active = Rc::new(RefCell::new(Vec::<operations_adapter::Operation>::new()));
        let history_active = active.clone();
        let generations = self.generation.clone();
        let weak = self.widget.downgrade();
        let history_source = (engine.clone(), account.id.clone());
        self.history_task
            .set(gtk::glib::spawn_future_local(async move {
                let mut rendered = None;
                loop {
                    if generation != generations.get() || weak.upgrade().is_none() {
                        break;
                    }
                    let now = gtk::glib::real_time() / 1000;
                    if history_visible.get() {
                        let state = (
                            history_cache.borrow().clone(),
                            history_active.borrow().clone(),
                            now / 60_000,
                        );
                        if rendered.as_ref() != Some(&state) {
                            history.show(state.0.as_deref(), &state.1, now);
                            rendered = Some(state);
                        }
                    } else {
                        rendered = None;
                    }
                    gtk::glib::timeout_future_seconds(1).await;
                    // The account may still have been starting when its history was read, and
                    // nothing else reads it again until a new result is published.
                    if history_visible.get() && history_cache.borrow().is_none() {
                        let (engine, account) = &history_source;
                        let entries = recent_entries(engine, account).await;
                        let mut cache = history_cache.borrow_mut();
                        if cache.is_none() {
                            *cache = entries;
                        }
                    }
                }
            }));
        self.handler
            .replace(Some(self.problem_indicator.connect_clicked({
                let nav = navigation.downgrade();
                let engine = engine.clone();
                let account = account.clone();
                let detail = self.detail.clone();
                let generations = self.generation.clone();
                move |_| {
                    let (nav, engine, account, generations) = (
                        nav.clone(),
                        engine.clone(),
                        account.clone(),
                        generations.clone(),
                    );
                    detail.set(gtk::glib::spawn_future_local(async move {
                        let status = engine.synchronization_status(account.id.clone()).await.ok();
                        let Some(view) = engine.account_synchronization_view(&account.id) else {
                            return;
                        };
                        if generations.get() == generation {
                            if let Some(nav) = nav.upgrade() {
                                super::diagnostic::show(
                                    &nav,
                                    &engine,
                                    &account,
                                    (&view, status.as_ref()),
                                );
                            }
                        }
                    }));
                }
            })));
        let initial = cursor.current();
        update_problem_indicator(&self.problem_indicator, &initial);
        let initial_operations = operations_adapter::account(&initial, None);
        let initial_active = initial_operations.len();
        active.borrow_mut().clone_from(&initial_operations);
        if visible.get() {
            let now = gtk::glib::real_time() / 1000;
            self.history
                .show(cached.borrow().as_deref(), &active.borrow(), now);
        }
        self.activity_data.borrow_mut().account(&initial);
        let remote = self
            .activity_data
            .borrow_mut()
            .supplement(&initial, &self.global_activity_data.borrow())[REMOTE];
        let overview = self.overview.borrow_mut().account(&initial, remote);
        self.activities.update(&overview);
        self.operations.set(overview.initial, initial_active);
        self.health
            .update(health_adapter::account(&initial), initial.state.paused);
        self.widget.set_visible(true);
        let problem_indicator = self.problem_indicator.clone();
        let operations = self.operations.clone();
        let health = self.health.clone();
        let activities = self.activities.clone();
        let activity_data = self.activity_data.clone();
        let overview_tracker = self.overview.clone();
        let global_activity_data = self.global_activity_data.clone();
        let widget = self.widget.downgrade();
        let generations = self.generation.clone();
        self.task.set(gtk::glib::spawn_future_local(async move {
            let mut view = initial;
            let mut previous_recent = None;
            loop {
                let recent = view.root.as_ref().map(|root| {
                    root.recent
                        .iter()
                        .map(|result| (result.id, result.outcome))
                        .collect::<Vec<_>>()
                });
                if previous_recent.as_ref() != Some(&recent) {
                    previous_recent = Some(recent);
                    let entries = recent_entries(&engine, &account.id).await;
                    if generation != generations.get() || widget.upgrade().is_none() {
                        break;
                    }
                    cached.replace(entries);
                }
                let Some(next) = cursor.changed().await else {
                    problem_indicator.set_visible(false);
                    operations.clear();
                    active.borrow_mut().clear();
                    if task_visible.get() {
                        let now = gtk::glib::real_time() / 1000;
                        task_history.show(cached.borrow().as_deref(), &active.borrow(), now);
                    }
                    if let Some(widget) = widget.upgrade() {
                        widget.set_visible(false);
                    }
                    break;
                };
                if generation != generations.get() || widget.upgrade().is_none() {
                    break;
                }
                update_problem_indicator(&problem_indicator, &next);
                let next_operations = operations_adapter::account(&next, None);
                let next_active = next_operations.len();
                active.borrow_mut().clone_from(&next_operations);
                if task_visible.get() {
                    let now = gtk::glib::real_time() / 1000;
                    task_history.show(cached.borrow().as_deref(), &active.borrow(), now);
                }
                activity_data.borrow_mut().account(&next);
                let remote = activity_data
                    .borrow_mut()
                    .supplement(&next, &global_activity_data.borrow())[REMOTE];
                let overview = overview_tracker.borrow_mut().account(&next, remote);
                activities.update(&overview);
                operations.set(overview.initial, next_active);
                health.update(health_adapter::account(&next), next.state.paused);
                view = next;
            }
        }));
    }
}

/// Confirmed results of `account`, or nothing while the service cannot read them.
async fn recent_entries(
    engine: &crate::client::EngineClient,
    account: &AccountId,
) -> Option<Vec<RecentActivityEntry>> {
    let entries = engine
        .recent_synchronization_activity(account.clone(), 50)
        .await
        .ok()?;
    Some(
        entries
            .into_iter()
            .map(RecentActivityEntry::account)
            .collect(),
    )
}

#[cfg(test)]
mod tests;

mod history;
