//! Home composition and global subscription.
use crate::ui::dashboard::subscription::SubscriptionTask;
use crate::{
    application::Context,
    ui::dashboard::{
        components::{
            accounts_group::AccountsGroup, sync_activities_group::SyncActivitiesGroup,
            sync_operations_group::SyncOperationsGroup, sync_status_card::SyncStatusCard,
        },
        presentation::{
            activities::{ActivitiesTracker, ActivityStatus, SyncActivitiesData},
            health as health_adapter, operations as operations_adapter,
        },
    },
};
use adw::{gtk, prelude::*};
use drivesync_engine::{
    sync_view::{EngineView, Summary},
    Account, Engine, ListAccountsRequest,
};
use gettextrs::gettext;
use std::{cell::RefCell, rc::Rc, sync::Arc};

pub(in crate::ui::dashboard) struct Home {
    pub(in crate::ui::dashboard) widget: gtk::Box,
    pub(in crate::ui::dashboard) set_accounts: Rc<dyn Fn(Vec<Account>)>,
    pub(in crate::ui::dashboard) set_unavailable: Rc<dyn Fn()>,
}

pub(in crate::ui::dashboard) fn build(
    context: &Context,
    navigation: &adw::NavigationView,
    activity_data: Rc<RefCell<ActivitiesTracker>>,
    navigate: impl Fn(&str) + 'static,
) -> Home {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 24);
    content.set_widget_name("dashboard-home");
    let card = SyncStatusCard::new();
    content.append(&card.widget);
    let activities = Rc::new(SyncActivitiesGroup::new());
    activities.widget.set_visible(false);
    content.append(&activities.widget);
    let operations = Rc::new(SyncOperationsGroup::new());
    operations.widget.set_visible(false);
    content.append(&operations.widget);
    let list = AccountsGroup::new(navigate);
    content.append(&list.widget);
    let roster = Rc::new(RefCell::new(None::<Vec<Account>>));
    let latest = Rc::new(RefCell::new(None::<Arc<EngineView>>));
    let update_list: Rc<dyn Fn(Vec<_>) -> bool> = Rc::new(list.weak_updater());
    let set_accounts: Rc<dyn Fn(Vec<Account>)> = Rc::new({
        let roster = roster.clone();
        let latest = latest.clone();
        let update_list = update_list.clone();
        let operations = operations.clone();
        move |accounts| {
            update_list(home_accounts(&accounts, latest.borrow().as_deref()));
            if let Some(view) = latest.borrow().as_deref() {
                update_operations(&operations, view, &accounts);
            }
            *roster.borrow_mut() = Some(accounts);
        }
    });
    let set_unavailable: Rc<dyn Fn()> = Rc::new({
        let roster = roster.clone();
        let unavailable = list.weak_unavailable();
        move || {
            if roster.borrow().is_none() {
                unavailable();
            }
        }
    });
    if let Some(engine) = context.engine.borrow().clone() {
        card.connect_activated({
            let navigation = navigation.downgrade();
            let engine = engine.clone();
            move || {
                if let Some(navigation) = navigation.upgrade() {
                    show_problems(&navigation, &engine);
                }
            }
        });
        let mut cursor = engine.subscribe_synchronization_view();
        let current = cursor.current();
        card.update(home_summary(&current), can_review(&current));
        update_activities(
            &activities,
            home_summary(&current),
            &activity_data.borrow_mut().global(&current),
        );
        update_operations(
            &operations,
            &current,
            roster.borrow().as_deref().unwrap_or(&[]),
        );
        *latest.borrow_mut() = Some(current.clone());
        let mut ids: Vec<_> = current.accounts.keys().cloned().collect();
        let update = card.weak_updater();
        let navigation = navigation.downgrade();
        let task = Rc::new(SubscriptionTask::default());
        let weak_activities = Rc::downgrade(&activities);
        let weak_operations = Rc::downgrade(&operations);
        task.set(gtk::glib::spawn_future_local(async move {
            while let Some(view) = cursor.changed().await {
                if !update(home_summary(&view), can_review(&view)) {
                    return;
                }
                let Some(activities) = weak_activities.upgrade() else {
                    return;
                };
                update_activities(
                    &activities,
                    home_summary(&view),
                    &activity_data.borrow_mut().global(&view),
                );
                if let Some(operations) = weak_operations.upgrade() {
                    update_operations(
                        &operations,
                        &view,
                        roster.borrow().as_deref().unwrap_or(&[]),
                    );
                }
                let next_ids: Vec<_> = view.accounts.keys().cloned().collect();
                if ids != next_ids {
                    ids = next_ids;
                    if let Some(navigation) = navigation.upgrade() {
                        let _ = navigation.activate_action("dashboard.refresh", None);
                    }
                }
                *latest.borrow_mut() = Some(view);
                if let Some(accounts) = roster.borrow().as_ref() {
                    if !update_list(home_accounts(accounts, latest.borrow().as_deref())) {
                        return;
                    }
                }
            }
            update(Summary::Unavailable, false);
            if let Some(activities) = weak_activities.upgrade() {
                activities.update(&Default::default());
                activities.widget.set_visible(false);
            }
            if let Some(operations) = weak_operations.upgrade() {
                operations.clear();
                operations.widget.set_visible(false);
            }
            *latest.borrow_mut() = None;
            if let Some(accounts) = roster.borrow().as_ref() {
                let mut unavailable = health_adapter::accounts(accounts, None);
                for account in &mut unavailable {
                    account.summary = Summary::Unavailable;
                }
                update_list(unavailable);
            }
        }));
        // The signal owns the task; the future itself only holds weak widget references.
        content.connect_visible_notify(move |_| {
            let _ = &task;
            let _ = &activities;
            let _ = &operations;
        });
    } else {
        card.update(Summary::Unavailable, false);
        operations.widget.set_visible(false);
    }
    Home {
        widget: content,
        set_accounts,
        set_unavailable,
    }
}

fn home_summary(view: &EngineView) -> Summary {
    if can_review(view) {
        Summary::NeedsAttention
    } else {
        view.state.summary
    }
}

fn home_accounts(
    accounts: &[Account],
    view: Option<&EngineView>,
) -> Vec<health_adapter::models::AccountHealthData> {
    let mut result = health_adapter::accounts(accounts, view);
    result.sort_by_key(|account| {
        !view.is_some_and(|view| {
            view.accounts
                .iter()
                .any(|(id, value)| id.0 == account.id && health_adapter::can_review(&value.state))
        })
    });
    result
}

fn update_activities(group: &SyncActivitiesGroup, summary: Summary, data: &SyncActivitiesData) {
    group.update(data);
    group.show_relevant_rows(data);
    group.widget.set_visible(show_activities(summary, data));
}

fn show_activities(summary: Summary, data: &SyncActivitiesData) -> bool {
    summary != Summary::Synchronized
        && data.iter().any(|activity| {
            matches!(
                activity.status,
                ActivityStatus::Running | ActivityStatus::Interrupted
            )
        })
}

fn update_operations(group: &SyncOperationsGroup, view: &EngineView, accounts: &[Account]) {
    let operations = operations_adapter::global(view, accounts);
    group.widget.set_visible(!operations.is_empty());
    group.update(operations);
}

fn can_review(view: &EngineView) -> bool {
    view.accounts
        .values()
        .any(|account| health_adapter::can_review(&account.state))
}

fn show_problems(navigation: &adw::NavigationView, engine: &Engine) {
    let page = adw::PreferencesPage::new();
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Synchronization problems"))
        .description(gettext(
            "Select an account to see its synchronization problems.",
        ))
        .build();
    let feedback = gtk::Label::new(Some(&gettext("Loading accounts…")));
    feedback.set_wrap(true);
    group.add(&feedback);
    page.add(&group);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&page));
    let navigation_page = adw::NavigationPage::new(&toolbar, &gettext("Synchronization problems"));
    navigation.push(&navigation_page);
    let engine = engine.clone();
    let navigation = navigation.downgrade();
    let group = group.downgrade();
    let feedback = feedback.downgrade();
    let navigation_page = navigation_page.downgrade();
    gtk::glib::spawn_future_local(async move {
        let result = engine
            .list_accounts(ListAccountsRequest { provider: None })
            .await;
        let (Some(group), Some(feedback)) = (group.upgrade(), feedback.upgrade()) else {
            return;
        };
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                feedback.set_label(&crate::core::error_messages::engine_error(&error));
                return;
            }
        };
        let view = engine.synchronization_view();
        let mut count = 0;
        for account in result.accounts {
            if view
                .accounts
                .get(&account.id)
                .is_none_or(|view| !health_adapter::can_review(&view.state))
            {
                continue;
            }
            count += 1;
            let title = account
                .display_name
                .as_deref()
                .or(account.email.as_deref())
                .unwrap_or(&account.provider_user_id);
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle(account.email.as_deref().unwrap_or(""))
                .use_markup(false)
                .activatable(true)
                .build();
            row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            row.connect_activated({
                let navigation = navigation.clone();
                let navigation_page = navigation_page.clone();
                let engine = engine.clone();
                move |_| {
                    let navigation = navigation.clone();
                    let navigation_page = navigation_page.clone();
                    let engine = engine.clone();
                    let account = account.clone();
                    gtk::glib::spawn_future_local(async move {
                        let status = engine.synchronization_status(account.id.clone()).await.ok();
                        if let (Some(nav), Some(page), Some(view)) = (
                            navigation.upgrade(),
                            navigation_page.upgrade(),
                            engine.account_synchronization_view(&account.id),
                        ) {
                            if nav.visible_page().as_ref() != Some(&page) {
                                return;
                            }
                            super::diagnostic::show(
                                &nav,
                                &engine,
                                &account,
                                (&view, status.as_ref()),
                            );
                        }
                    });
                }
            });
            group.add(&row);
        }
        if count == 0 {
            feedback.set_label(&gettext("No accounts need attention right now."));
        } else {
            group.remove(&feedback);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::dashboard::presentation::activities::ActivityData;

    #[test]
    #[ignore = "requires an isolated GTK display"]
    fn home_activity_visibility_follows_state() {
        adw::init().unwrap();
        let group = SyncActivitiesGroup::new();
        let mut data = [ActivityData::default(); 3];
        update_activities(&group, Summary::Checking, &data);
        assert!(!group.widget.is_visible());
        data[0].status = ActivityStatus::Running;
        update_activities(&group, Summary::Checking, &data);
        assert!(group.widget.is_visible());
        update_activities(&group, Summary::Synchronized, &data);
        assert!(!group.widget.is_visible());
        data[0].status = ActivityStatus::Interrupted;
        update_activities(&group, Summary::NeedsAttention, &data);
        assert!(group.widget.is_visible());
    }

    #[test]
    fn home_only_shows_relevant_activities() {
        let mut data = [ActivityData::default(); 3];
        assert!(!show_activities(Summary::Checking, &data));
        data[0].status = ActivityStatus::Idle;
        assert!(!show_activities(Summary::Checking, &data));
        data[1].status = ActivityStatus::Running;
        assert!(show_activities(Summary::Checking, &data));
        assert!(!show_activities(Summary::Synchronized, &data));
        data[1].status = ActivityStatus::Interrupted;
        assert!(show_activities(Summary::NeedsAttention, &data));
    }
}
