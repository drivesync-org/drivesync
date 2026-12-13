//! Native account navigation, independent of account loading and persistence.
use adw::{gtk, prelude::*};
use drivesync_engine::{Account, AccountId};
use gettextrs::gettext;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Clone)]
struct AccountRow {
    id: AccountId,
    row: adw::ActionRow,
    status: gtk::Image,
    selected: gtk::Image,
}

type MenuFactory = Rc<dyn Fn(&Account) -> gtk::MenuButton>;

#[derive(Clone)]
pub(super) struct AccountSidebar {
    pub(crate) heading: gtk::Label,
    pub(crate) list: gtk::ListBox,
    accounts: Rc<RefCell<Vec<Account>>>,
    rebuilding: Rc<Cell<bool>>,
    menu: Option<MenuFactory>,
    rows: Rc<RefCell<Vec<AccountRow>>>,
    view: Rc<RefCell<Option<std::sync::Arc<drivesync_engine::sync_view::EngineView>>>>,
}
#[derive(Clone)]
pub(super) struct SidebarHandle {
    heading: gtk::glib::WeakRef<gtk::Label>,
    list: gtk::glib::WeakRef<gtk::ListBox>,
    accounts: Rc<RefCell<Vec<Account>>>,
    rebuilding: Rc<Cell<bool>>,
    menu: Option<MenuFactory>,
    rows: Rc<RefCell<Vec<AccountRow>>>,
    view: Rc<RefCell<Option<std::sync::Arc<drivesync_engine::sync_view::EngineView>>>>,
}
impl SidebarHandle {
    pub(crate) fn upgrade(&self) -> Option<AccountSidebar> {
        Some(AccountSidebar {
            heading: self.heading.upgrade()?,
            list: self.list.upgrade()?,
            accounts: self.accounts.clone(),
            rebuilding: self.rebuilding.clone(),
            menu: self.menu.clone(),
            rows: self.rows.clone(),
            view: self.view.clone(),
        })
    }
}
impl AccountSidebar {
    pub(crate) fn downgrade(&self) -> SidebarHandle {
        SidebarHandle {
            heading: self.heading.downgrade(),
            list: self.list.downgrade(),
            accounts: self.accounts.clone(),
            rebuilding: self.rebuilding.clone(),
            menu: self.menu.clone(),
            rows: self.rows.clone(),
            view: self.view.clone(),
        }
    }
    pub(crate) fn new() -> Self {
        let heading = gtk::Label::builder()
            .label(account_count_label(0))
            .xalign(0.0)
            .css_classes(["heading"])
            .margin_top(12)
            .margin_bottom(4)
            .margin_start(12)
            .margin_end(12)
            .build();
        heading.set_widget_name("dashboard-accounts-heading");
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Single)
            .activate_on_single_click(true)
            .css_classes(["navigation-sidebar"])
            .build();
        list.set_widget_name("dashboard-accounts");
        let rows = Rc::new(RefCell::new(Vec::<AccountRow>::new()));
        let rebuilding = Rc::new(Cell::new(false));
        list.connect_row_selected({
            let rebuilding = rebuilding.clone();
            let rows = rows.clone();
            move |_, selected| {
                if rebuilding.get() {
                    return;
                }
                for entry in rows.borrow().iter() {
                    entry
                        .selected
                        .set_opacity(if selected == Some(entry.row.upcast_ref()) {
                            1.0
                        } else {
                            0.0
                        });
                }
            }
        });
        Self {
            heading,
            list,
            accounts: Rc::default(),
            rebuilding,
            menu: None,
            rows,
            view: Rc::default(),
        }
    }
    pub(crate) fn with_menu(
        mut self,
        factory: impl Fn(&Account) -> gtk::MenuButton + 'static,
    ) -> Self {
        self.menu = Some(Rc::new(factory));
        self
    }
    pub(crate) fn selected(&self) -> Option<Account> {
        let index = self.list.selected_row()?.index() as usize;
        self.accounts.borrow().get(index).cloned()
    }
    pub(crate) fn select_id(&self, id: &str) {
        let index = self
            .accounts
            .borrow()
            .iter()
            .position(|account| account.id.0 == id);
        if let Some(index) = index {
            self.list
                .select_row(self.list.row_at_index(index as i32).as_ref());
        }
    }
    /// Reconcile by identity, retaining row objects, focus and the existing account order.
    pub(crate) fn set_accounts(&self, mut accounts: Vec<Account>) {
        let selected = self.selected().map(|account| account.id);
        let old = self.accounts.borrow();
        accounts.sort_by_key(|account| {
            old.iter()
                .position(|previous| previous.id == account.id)
                .unwrap_or(usize::MAX)
        });
        drop(old);
        self.rebuilding.set(true);
        let mut rows = self.rows.borrow_mut();
        rows.retain(|entry| {
            let keep = accounts.iter().any(|account| account.id == entry.id);
            if !keep {
                self.list.remove(&entry.row);
            }
            keep
        });
        for account in &accounts {
            let name = account
                .display_name
                .as_deref()
                .or(account.email.as_deref())
                .unwrap_or(&account.provider_user_id);
            if let Some(entry) = rows.iter().find(|entry| entry.id == account.id) {
                entry.row.set_title(name);
                entry
                    .row
                    .set_subtitle(account.email.as_deref().unwrap_or(""));
                continue;
            }
            let row = adw::ActionRow::builder()
                .title(name)
                .subtitle(account.email.as_deref().unwrap_or(""))
                .use_markup(false)
                .activatable(true)
                .build();
            row.set_title_lines(1);
            row.set_subtitle_lines(1);
            let status = gtk::Image::new();
            status.set_pixel_size(16);
            row.add_prefix(&status);
            let selected = gtk::Image::from_icon_name("go-next-symbolic");
            selected.set_opacity(0.0);
            selected.set_can_target(false);
            row.add_suffix(&selected);
            if let Some(menu) = &self.menu {
                row.add_suffix(&menu(account));
            }
            self.list.append(&row);
            rows.push(AccountRow {
                id: account.id.clone(),
                row,
                status,
                selected,
            });
        }
        drop(rows);
        self.heading.set_label(&account_count_label(accounts.len()));
        *self.accounts.borrow_mut() = accounts;
        if let Some(id) = selected.as_ref() {
            self.select_id(&id.0);
        }
        self.rebuilding.set(false);
        self.update_status();
        // Metadata refreshes must not reactivate the selected account page.
        if selected.is_some() && self.selected().is_none() {
            self.list
                .emit_by_name::<()>("row-selected", &[&self.list.selected_row()]);
        }
    }

    pub(crate) fn set_view(
        &self,
        view: Option<std::sync::Arc<drivesync_engine::sync_view::EngineView>>,
    ) {
        *self.view.borrow_mut() = view;
        self.update_status();
    }

    fn update_status(&self) {
        use crate::ui::dashboard::presentation::health;
        let accounts = self.accounts.borrow();
        let view = self.view.borrow();
        for (entry, data) in self
            .rows
            .borrow()
            .iter()
            .zip(health::accounts(&accounts, view.as_deref()))
        {
            entry
                .selected
                .set_opacity(if entry.row.is_selected() { 1.0 } else { 0.0 });
            let problem = view
                .as_ref()
                .and_then(|view| view.accounts.get(&entry.id))
                .is_some_and(|account| health::can_review(&account.state));
            let summary = if problem {
                drivesync_engine::sync_view::Summary::NeedsAttention
            } else {
                data.summary
            };
            let (title, icon, style) = health::models::presentation(summary);
            entry.status.set_icon_name(Some(icon));
            entry.status.set_tooltip_text(Some(&title));
            entry.status.set_css_classes(
                if style.is_empty() {
                    vec![]
                } else {
                    vec![style]
                }
                .as_slice(),
            );
            entry
                .row
                .update_property(&[gtk::accessible::Property::Description(&title)]);
        }
    }
    pub(crate) fn on_selected(&self, callback: impl Fn(Option<Account>) + 'static) {
        let accounts = self.accounts.clone();
        let rebuilding = self.rebuilding.clone();
        self.list.connect_row_selected(move |_, row| {
            if !rebuilding.get() {
                callback(row.and_then(|row| accounts.borrow().get(row.index() as usize).cloned()));
            }
        });
    }
}

fn account_count_label(count: usize) -> String {
    gettext("Accounts · {count}").replace("{count}", &count.to_string())
}

#[cfg(test)]
pub(super) fn exercise(account: &Account) {
    let sidebar = AccountSidebar::new();
    let mut second = account.clone();
    second.id = AccountId("sidebar-second".into());
    second.display_name = Some("Work <&>".into());
    sidebar.set_accounts(vec![account.clone(), second.clone()]);
    sidebar
        .list
        .select_row(sidebar.list.row_at_index(1).as_ref());
    assert_eq!(sidebar.selected().unwrap().id, second.id);
    let first_row = sidebar.list.row_at_index(0).unwrap();
    let changes = Rc::new(Cell::new(0));
    sidebar.on_selected({
        let changes = changes.clone();
        move |_| changes.set(changes.get() + 1)
    });
    sidebar.set_accounts(vec![second.clone(), account.clone()]);
    assert_eq!(sidebar.list.row_at_index(0).unwrap(), first_row);
    assert_eq!(sidebar.list.selected_row().unwrap().index(), 1);
    assert_eq!(changes.get(), 0);
    assert_eq!(sidebar.rows.borrow()[1].selected.opacity(), 1.0);
    assert_eq!(sidebar.rows.borrow()[0].selected.opacity(), 0.0);
    use drivesync_engine::sync_view::*;
    let mut state = State {
        functional: Functional::Checking,
        lifecycle: Lifecycle::Active,
        operational: Operational::Working,
        convergence: Convergence::Checking,
        available: true,
        attention: Attention::default(),
        summary: Summary::Checking,
    };
    let mut view = EngineView {
        revision: 1,
        state: state.clone(),
        accounts: Default::default(),
        active_accounts: 0,
        working_accounts: 0,
        waiting_accounts: 0,
        attention_accounts: 0,
        actions: vec![],
        featured: None,
        progress: Coverage::Unavailable,
    };
    for summary in [
        drivesync_engine::sync_view::Summary::Synchronized,
        drivesync_engine::sync_view::Summary::Synchronizing,
        drivesync_engine::sync_view::Summary::Waiting,
        drivesync_engine::sync_view::Summary::NeedsAttention,
    ] {
        state.summary = summary;
        view.accounts.insert(
            second.id.clone(),
            std::sync::Arc::new(drivesync_engine::sync_view::AccountView {
                account: second.id.clone(),
                revision: 1,
                state: state.clone(),
                root: None,
            }),
        );
        sidebar.set_view(Some(std::sync::Arc::new(view.clone())));
        assert_eq!(
            sidebar.rows.borrow()[1].status.icon_name().as_deref(),
            Some(crate::ui::dashboard::presentation::health::models::presentation(summary).1)
        );
        assert_eq!(sidebar.list.row_at_index(0).unwrap(), first_row);
    }
    assert_eq!(changes.get(), 0);
    assert_eq!(sidebar.selected().unwrap().id, second.id);
    sidebar.set_accounts(vec![account.clone()]);
    assert!(sidebar.selected().is_none());
    assert_eq!(changes.get(), 1);
    sidebar.set_accounts(Vec::new());
    assert!(sidebar.selected().is_none());
}
