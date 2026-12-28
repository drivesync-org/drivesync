//! Fictional presentation samples using the application's native dashboard components.
use super::{
    components::{
        accounts_group::AccountsGroup,
        recent_activity::{RecentActivityEntry, RecentActivityList},
        sync_activities_group::SyncActivitiesGroup,
        sync_operations_group::SyncOperationsGroup,
        sync_status_card::SyncStatusCard,
    },
    presentation::{
        activities::{ActivityData, ActivityStatus, Count, Overview, Synchronized},
        health::{self, models::SyncHealth},
    },
};
use crate::screenshots::{find, settle, Capture};
use adw::{gtk, prelude::*};
use drivesync_engine::{
    sync_view::{InitialProgress, Unit},
    Account, RecentActivity, RecentActivityKind, Timestamp,
};

fn clear(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}
fn sample(container: &gtk::Box, health: SyncHealth, running: bool) {
    clear(container);
    let card = SyncStatusCard::new();
    card.update(health, None);
    container.append(&card.widget);
    let activities = SyncActivitiesGroup::new();
    let status = if running {
        ActivityStatus::Running
    } else if health == SyncHealth::NeedsAttention {
        ActivityStatus::Interrupted
    } else {
        ActivityStatus::Idle
    };
    let synchronized = if running { 836 } else { 1248 };
    activities.update(&Overview {
        remote: ActivityData {
            count: Some(Count {
                unit: Unit::ItemsCollected,
                value: 1248,
            }),
            partial: false,
            status,
        },
        synchronized: Synchronized {
            count: Some((synchronized, 1248)),
            partial: false,
            status,
            blocked: false,
        },
        initial: None,
    });
    container.append(&activities.widget);
    let operations = SyncOperationsGroup::new();
    if running {
        operations.set(
            Some(InitialProgress {
                assessed: synchronized,
                total: 1248,
                listing_complete: true,
            }),
            1,
        );
    }
    container.append(&operations.widget);
    container.set_visible(true);
}
fn history() -> RecentActivityList {
    let list = RecentActivityList::new();
    list.use_sidebar_style();
    let now = 1_800_000_000_000i64;
    let entries = [
        (
            RecentActivityKind::Upload,
            crate::screenshots::fictional(
                "Project presentation.pdf",
                "Apresentação do projeto.pdf",
            ),
        ),
        (
            RecentActivityKind::Download,
            crate::screenshots::fictional("Vacation photos.zip", "Fotografias da viagem.zip"),
        ),
        (
            RecentActivityKind::Update,
            crate::screenshots::fictional("Semester plan.ods", "Planejamento do semestre.ods"),
        ),
        (
            RecentActivityKind::Rename,
            crate::screenshots::fictional(
                "References.pdf → References (1).pdf",
                "Referências.pdf → Referências (1).pdf",
            ),
        ),
        (
            RecentActivityKind::CreateFolder,
            crate::screenshots::fictional("2027 projects", "Projetos de 2027"),
        ),
        (
            RecentActivityKind::Move,
            crate::screenshots::fictional("Brand guidelines.pdf", "Manual da marca.pdf"),
        ),
        (
            RecentActivityKind::ProjectShortcut,
            crate::screenshots::fictional("Meeting notes", "Notas da reunião"),
        ),
        (
            RecentActivityKind::Trash,
            crate::screenshots::fictional("Old draft.odt", "Rascunho antigo.odt"),
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (kind, name))| RecentActivityEntry {
        account: None,
        account_name: None,
        activity: RecentActivity {
            kind,
            name: name.into(),
            size: if matches!(
                kind,
                RecentActivityKind::CreateFolder
                    | RecentActivityKind::Move
                    | RecentActivityKind::Rename
                    | RecentActivityKind::Trash
                    | RecentActivityKind::ProjectShortcut
            ) {
                None
            } else {
                Some(2_400_000)
            },
            confirmed_at: Timestamp {
                unix_millis: now - (i as i64 + 1) * 120_000,
            },
        },
    })
    .collect::<Vec<_>>();
    list.show(Some(&entries), &[], now);
    list
}

pub(crate) fn render(
    window: &adw::ApplicationWindow,
    capture: &Capture,
    accounts: &[Account],
    context: &crate::application::Context,
) -> adw::NavigationView {
    let nav = adw::NavigationView::new();
    let page = super::navigation::screenshot_roster(&nav, accounts.to_vec());
    nav.add(&page);
    // Keep the real Add Account control enabled without binding authentication.
    let actions = gtk::gio::SimpleActionGroup::new();
    actions.add_action(&gtk::gio::SimpleAction::new("open", None));
    nav.insert_action_group("connection", Some(&actions));
    window.set_content(Some(&nav));
    window.present();
    settle();
    let home = find(&page, "dashboard-home")
        .downcast::<gtk::Box>()
        .unwrap();
    sample(&home, SyncHealth::Checking, true);
    let list = AccountsGroup::new(|_| {});
    let mut summaries = health::accounts(accounts, None);
    for (data, state) in summaries.iter_mut().zip([
        SyncHealth::Healthy,
        SyncHealth::Checking,
        SyncHealth::Pending,
        SyncHealth::NeedsAttention,
    ]) {
        data.health = state;
    }
    (list.weak_updater())(summaries);
    home.append(&list.widget);
    capture.window(window.upcast_ref(), "02-dashboard-syncing");
    sample(&home, SyncHealth::Healthy, false);
    let list = AccountsGroup::new(|_| {});
    let mut summaries = health::accounts(accounts, None);
    for data in &mut summaries {
        data.health = SyncHealth::Healthy;
    }
    (list.weak_updater())(summaries);
    home.append(&list.widget);
    capture.window(window.upcast_ref(), "01-dashboard-synchronized");
    let roster = find(&page, "dashboard-accounts")
        .downcast::<gtk::ListBox>()
        .unwrap();
    let stack = find(&page, "dashboard-content")
        .downcast::<adw::Clamp>()
        .unwrap()
        .child()
        .unwrap()
        .downcast::<gtk::Stack>()
        .unwrap();
    let account_body = stack
        .child_by_name("account")
        .unwrap()
        .downcast::<gtk::Box>()
        .unwrap();
    roster.select_row(roster.row_at_index(1).as_ref());
    settle();
    sample(&account_body, SyncHealth::Checking, true);
    let shortcuts = crate::ui::components::folder_shortcuts::FolderShortcuts::new();
    shortcuts.set_account(Some(&accounts[1]), None);
    account_body.insert_child_after(&shortcuts.widget, account_body.first_child().as_ref());
    find(&page, "dashboard-sync-problems").set_visible(false);
    stack.set_visible_child_name("account");
    capture.window(window.upcast_ref(), "03-account-details");
    let old = find(&page, "dashboard-recent-activity");
    let history_box = old.parent().unwrap().downcast::<gtk::Box>().unwrap();
    history_box.remove(&old);
    let history = history();
    history_box.append(&history.widget);
    let split = find(&page, "dashboard-activity-split")
        .downcast::<adw::OverlaySplitView>()
        .unwrap();
    split.set_show_sidebar(true);
    capture.window(window.upcast_ref(), "04-operation-history");
    split.set_show_sidebar(false);
    let home_navigation = find(&page, "dashboard-home-navigation")
        .downcast::<gtk::ListBox>()
        .unwrap();
    home_navigation.select_row(home_navigation.row_at_index(0).as_ref());
    split.set_show_sidebar(false);
    diagnostic(&nav, &accounts[1], context, false);
    capture.window(window.upcast_ref(), "05-conflict-list");
    nav.pop();
    settle();
    super::pages::screenshot_conflicts(window.upcast_ref(), capture);
    diagnostic(&nav, &accounts[3], context, false);
    capture.window(window.upcast_ref(), "08-diagnostics");
    nav.pop();
    settle();
    diagnostic(&nav, &accounts[3], context, true);
    capture.window(window.upcast_ref(), "07-duplicate-names");
    nav.pop();
    settle();
    nav
}

fn diagnostic(
    nav: &adw::NavigationView,
    account: &Account,
    context: &crate::application::Context,
    duplicate: bool,
) {
    use drivesync_engine::{sync_view::*, *};
    let view = AccountView {
        account: account.id.clone(),
        revision: 1,
        root: None,
        state: State {
            functional: Functional::Interrupted,
            lifecycle: Lifecycle::Active,
            operational: Operational::Waiting,
            convergence: Convergence::Unverified,
            available: true,
            attention: Attention {
                intervention: account.id.0 != "screenshot-studio",
                ..Default::default()
            },
            paused: None,
            summary: Summary::NeedsAttention,
        },
    };
    let status = SynchronizationStatus {
        account_id: account.id.clone(),
        work: Default::default(),
        pending: None,
        state: SynchronizationState::Failed,
        activity: SynchronizationActivity::None,
        current_item: Some(SynchronizationItem {
            local_path: None,
            item_id: None,
            remote_id: None,
            display_name: Some(
                crate::screenshots::fictional(
                    if duplicate {
                        "Project proposal.odt"
                    } else {
                        "Vacation photos.zip"
                    },
                    if duplicate {
                        "Proposta do projeto.odt"
                    } else {
                        "Fotografias da viagem.zip"
                    },
                )
                .into(),
            ),
        }),
        current_operation: None,
        progress: None,
        verification: None,
        issue: Some(SynchronizationIssue {
            kind: if duplicate {
                SynchronizationIssueKind::Unsupported(Some(
                    SynchronizationProjectionIssue::NameCollision,
                ))
            } else if account.id.0 == "screenshot-studio" {
                SynchronizationIssueKind::Conflict
            } else {
                SynchronizationIssueKind::RecoveryRequired
            },
            retryable: false,
        }),
        updated_at: Timestamp { unix_millis: 0 },
    };
    super::pages::diagnostic::show(
        nav,
        context.engine.borrow().as_ref().unwrap(),
        account,
        (&view, Some(&status)),
    );
}
