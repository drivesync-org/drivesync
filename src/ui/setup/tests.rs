//! Display-only setup checks. No OAuth, portals or real account storage is used.
use super::{
    dialog::SetupDialog,
    models::{SetupState, Step},
};
use crate::application::Context;
use adw::{gtk, prelude::*};
use drivesync_engine::Account;

/// Called on the same GTK thread as the other application layout fixtures.
pub(crate) fn exercise(
    window: &adw::ApplicationWindow,
    account: &Account,
    capture: impl Fn(&gtk::Window, &str),
) {
    let providers = crate::services::setup::list_providers();
    // A redraw triggered by either side of a GTK group transition must not
    // interfere with the other button becoming active.
    let mut other = providers[0].clone();
    other.id = drivesync_engine::ProviderId("fixture-other".into());
    let selector = std::rc::Rc::new(super::pages::ProviderPage::new(&[
        providers[0].clone(),
        other.clone(),
    ]));
    let selected = std::rc::Rc::new(std::cell::RefCell::new(None));
    let current = selected.clone();
    let weak_selector = std::rc::Rc::downgrade(&selector);
    selector.on_selected(std::rc::Rc::new(move |id, active| {
        if active {
            *current.borrow_mut() = Some(id);
        } else if current.borrow().as_ref() == Some(&id) {
            current.borrow_mut().take();
        }
        weak_selector
            .upgrade()
            .unwrap()
            .set_selected(current.borrow().as_ref(), true);
    }));
    let mut checks = Vec::new();
    collect_checks(selector.widget().upcast_ref(), &mut checks);
    assert_eq!(checks.len(), 2);
    checks[0].set_active(true);
    checks[1].set_active(true);
    assert!(!checks[0].is_active());
    assert!(checks[1].is_active());
    assert_eq!(*selected.borrow(), Some(other.id));
    let previous = selected.borrow().clone();
    selector.set_selected(None, true);
    assert_eq!(
        *selected.borrow(),
        previous,
        "rendering must not emit user selection events"
    );

    // Snapshot the same content mounted directly in one window, without a parent.
    window.set_visible(false);
    let dialog = adw::Window::builder()
        .default_width(680)
        .default_height(620)
        .build();
    let view = SetupDialog::new(dialog.upcast_ref(), &providers);
    dialog.set_content(Some(view.widget()));
    let mut state = SetupState::default();
    view.render(&state);
    assert!(!find(dialog.upcast_ref(), "setup-continue").is_sensitive());
    let progress = find(dialog.upcast_ref(), "setup-progress")
        .downcast::<gtk::ProgressBar>()
        .unwrap();
    assert_eq!(progress.fraction(), 1.0 / 8.0);
    capture(dialog.upcast_ref(), "setup-provider");
    state.select_provider(providers[0].clone());
    state.step = Step::Credentials;
    view.render(&state);
    if crate::application::APP_ID == "com.rtosta.DriveSync" {
        assert!(!find(dialog.upcast_ref(), "setup-connect").is_visible());
        assert!(crate::application::config().google_oauth_file.is_none());
    }
    assert!(find(dialog.upcast_ref(), "setup-create-credentials").is_visible());
    assert!(find(dialog.upcast_ref(), "setup-import-credentials").is_visible());
    capture(dialog.upcast_ref(), "setup-connection");
    let header_position = header_centers(dialog.upcast_ref(), "connection");
    assert!(!find(dialog.upcast_ref(), "setup-continue").is_sensitive());
    assert!(!find(dialog.upcast_ref(), "setup-copy").is_visible());
    state.step = Step::Connection;
    state.signing_in = true;
    state.busy = true;
    state.authorization_url = Some("https://example.invalid/authorize".into());
    view.render(&state);
    assert!(find(dialog.upcast_ref(), "setup-connect").is_sensitive());
    assert!(find(dialog.upcast_ref(), "setup-copy").is_visible());
    assert_eq!(
        find(dialog.upcast_ref(), "setup-connect-label")
            .downcast::<gtk::Label>()
            .unwrap()
            .label()
            .as_str(),
        gettextrs::gettext("Cancel sign-in").as_str()
    );
    assert!(!find(dialog.upcast_ref(), "setup-create-credentials").is_sensitive());
    assert!(!find(dialog.upcast_ref(), "setup-import-credentials").is_sensitive());
    capture(dialog.upcast_ref(), "setup-connection-waiting");
    state.cancelling_sign_in = true;
    view.render(&state);
    assert!(!find(dialog.upcast_ref(), "setup-connect").is_sensitive());
    state.cancelling_sign_in = false;
    state.signing_in = false;
    state.busy = false;
    state.authorization_url = None;
    state.account = Some(account.clone());
    view.render(&state);
    capture(dialog.upcast_ref(), "setup-connection-authorized");
    state.require_remote_authorization();
    view.render(&state);
    assert!(!find(dialog.upcast_ref(), "setup-continue").is_sensitive());
    assert!(find(dialog.upcast_ref(), "setup-connect").is_visible());
    assert_eq!(
        find(dialog.upcast_ref(), "setup-connect-label")
            .downcast::<gtk::Label>()
            .unwrap()
            .label()
            .as_str(),
        gettextrs::gettext("Authorize Drive access…").as_str()
    );
    capture(dialog.upcast_ref(), "setup-reauthorize-drive");
    state.remote_authorization_required = false;
    state.feedback.clear();
    state.step = Step::Folders;
    state.account_nickname = "Trabalho".into();
    state.draft.local_uri =
        Some("file:///run/user/1000/doc/fixture-portal-grant/Downloads/Google%20Drive".into());
    let root = crate::ui::components::remote_folder_picker::MockFolderSource::default().root();
    state.remote_folder = Some(
        crate::ui::components::remote_folder_picker::RemoteFolderLocation {
            folder: root.clone(),
            path: vec![root],
        },
    );
    view.render(&state);
    capture(dialog.upcast_ref(), "setup-folders");
    assert_eq!(
        header_centers(dialog.upcast_ref(), "folders"),
        header_position,
        "artwork and titles must stay horizontally centered between setup steps"
    );
    let scroll = find(dialog.upcast_ref(), "setup-folders-scroll")
        .downcast::<gtk::ScrolledWindow>()
        .unwrap();
    assert!(
        scroll.vadjustment().upper() <= scroll.vadjustment().page_size() + 1.0,
        "configuration content must fit at the common setup minimum"
    );
    state.step = Step::Preferences;
    view.render(&state);
    let confirmation = find(dialog.upcast_ref(), "account-confirm-deletions")
        .downcast::<adw::SwitchRow>()
        .unwrap();
    let propagation = find(dialog.upcast_ref(), "account-propagate-deletions")
        .downcast::<adw::SwitchRow>()
        .unwrap();
    assert!(confirmation.is_active());
    assert!(propagation.is_active());
    assert!(find(dialog.upcast_ref(), "preferences-on-demand").is_visible());
    capture(dialog.upcast_ref(), "setup-preferences");
    state.step = Step::Review;
    let local = state.draft.local_uri.clone();
    let remote = state.remote_folder.clone();
    state.back();
    state.back();
    view.render(&state);
    assert_eq!(state.draft.local_uri, local);
    assert_eq!(state.remote_folder, remote);
    assert!(confirmation.is_active());
    assert!(propagation.is_active());
    state.step = Step::Review;
    view.render(&state);
    assert_eq!(progress.fraction(), 1.0);
    assert!(find(dialog.upcast_ref(), "setup-start").is_sensitive());
    capture(dialog.upcast_ref(), "setup-review");
    assert_eq!(
        header_centers(dialog.upcast_ref(), "review"),
        header_position,
        "artwork and titles must stay horizontally centered between setup steps"
    );
    let scroll = find(dialog.upcast_ref(), "setup-review-scroll")
        .downcast::<gtk::ScrolledWindow>()
        .unwrap();
    assert!(
        scroll.vadjustment().upper() <= scroll.vadjustment().page_size() + 1.0,
        "review content must fit at the common setup minimum"
    );
    dialog.set_default_size(360, 480);
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
    capture(dialog.upcast_ref(), "setup-review-small-dark");
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceLight);
    dialog.destroy();

    let (host, nav, toasts) = new_host();
    let context = new_context(&[]);
    let setup = super::show(&context, &nav, &toasts, None);
    assert_eq!(setup, host.clone().upcast::<gtk::Window>());
    assert_eq!(setup, super::show(&context, &nav, &toasts, None));
    assert_eq!(
        visible_windows(),
        1,
        "setup must occupy the only visible window"
    );
    let check = find_type::<gtk::CheckButton>(setup.upcast_ref()).unwrap();
    let next = find(&setup, "setup-continue")
        .downcast::<gtk::Button>()
        .unwrap();
    check.set_active(true);
    assert!(next.is_sensitive());
    check.set_active(false);
    assert!(!next.is_sensitive());
    next.emit_clicked();
    assert_eq!(
        find_type::<gtk::Stack>(setup.upcast_ref())
            .unwrap()
            .visible_child_name()
            .as_deref(),
        Some("provider")
    );
    check.set_active(true);
    next.emit_clicked();
    assert!(!next.is_sensitive());
    setup.close();
    wait_until(|| !setup.is_visible());

    let uri = gtk::gio::File::for_path(gtk::glib::user_data_dir())
        .uri()
        .to_string();
    let (host, nav, toasts) = new_host();
    let context = new_context(std::slice::from_ref(account));
    let setup = super::controller::Controller::with_local_choice(
        &context,
        &nav,
        &toasts,
        account.clone(),
        uri.clone(),
    );
    let next = find(&setup, "setup-continue")
        .downcast::<gtk::Button>()
        .unwrap();
    assert!(!next.is_sensitive(), "both folders are required");
    let choose = find(&setup, "setup-choose-remote")
        .downcast::<gtk::Button>()
        .unwrap();
    choose.emit_clicked();
    let picker = remote_picker();
    assert_eq!(picker.transient_for().as_ref(), Some(&setup));
    assert!(!choose.is_sensitive());
    button_with_label(picker.upcast_ref(), &gettextrs::gettext("Cancel"))
        .unwrap()
        .emit_clicked();
    assert!(choose.is_sensitive());
    assert!(!next.is_sensitive());
    choose.emit_clicked();
    let picker = remote_picker();
    let grid = find_type::<gtk::GridView>(picker.upcast_ref()).unwrap();
    let selection = grid
        .model()
        .unwrap()
        .downcast::<gtk::SingleSelection>()
        .unwrap();
    wait_until(|| selection.n_items() == 4);
    selection.set_selected(1);
    button_with_label(picker.upcast_ref(), &gettextrs::gettext("Select folder"))
        .unwrap()
        .emit_clicked();
    assert!(next.is_sensitive());
    let remote_row = find(&setup, "setup-remote-folder")
        .downcast::<adw::ActionRow>()
        .unwrap();
    assert_eq!(
        remote_row.subtitle().as_deref(),
        Some("Meu Drive / Projetos")
    );
    choose.emit_clicked();
    let picker = remote_picker();
    button_with_label(picker.upcast_ref(), &gettextrs::gettext("Cancel"))
        .unwrap()
        .emit_clicked();
    assert_eq!(
        remote_row.subtitle().as_deref(),
        Some("Meu Drive / Projetos")
    );
    assert!(next.is_sensitive());
    next.emit_clicked();
    if next.is_visible() && next.is_sensitive() {
        next.emit_clicked();
    }
    wait_until(|| next.widget_name() == "setup-start");
    assert_eq!(
        find(&setup, "setup-review-remote")
            .downcast::<adw::ActionRow>()
            .unwrap()
            .subtitle()
            .as_deref(),
        Some("Meu Drive / Projetos")
    );
    assert!(find(&setup, "setup-start").is_sensitive());
    assert!(find_type::<adw::NavigationSplitView>(setup.upcast_ref()).is_none());
    assert_eq!(visible_windows(), 1);
    capture(&setup, "setup-single-window-review");
    setup.close();
    wait_until(|| !host.is_visible());
    assert!(gtk::glib::MainContext::default()
        .block_on(
            context
                .engine
                .borrow()
                .as_ref()
                .unwrap()
                .list_accounts(drivesync_engine::ListAccountsRequest { provider: None })
        )
        .unwrap()
        .accounts
        .iter()
        .any(|saved| saved.id == account.id));

    // Closing setup also destroys an outstanding modal picker without applying it.
    let (host, nav, toasts) = new_host();
    let context = new_context(std::slice::from_ref(account));
    let setup = super::controller::Controller::with_local_choice(
        &context,
        &nav,
        &toasts,
        account.clone(),
        uri.clone(),
    );
    find(&setup, "setup-choose-remote")
        .downcast::<gtk::Button>()
        .unwrap()
        .emit_clicked();
    let picker = remote_picker();
    setup.close();
    wait_until(|| !host.is_visible());
    assert!(!picker.is_visible());

    // Explicit logout returns to the first page in the same window.
    let (host, nav, toasts) = new_host();
    let context = new_context(std::slice::from_ref(account));
    let setup = super::show(&context, &nav, &toasts, Some(account.clone()));
    let remove = find(&setup, "setup-disconnect")
        .downcast::<gtk::Button>()
        .unwrap();
    remove.emit_clicked();
    answer_confirmation("cancel");
    assert!(remove.is_visible());
    remove.emit_clicked();
    answer_confirmation("disconnect");
    wait_until(|| !remove.is_visible());
    assert_eq!(
        find_type::<gtk::Stack>(setup.upcast_ref())
            .unwrap()
            .visible_child_name()
            .as_deref(),
        Some("provider")
    );
    assert!(!find(&setup, "setup-continue").is_sensitive());
    assert_eq!(visible_windows(), 1);
    setup.close();
    wait_until(|| !host.is_visible());

    // Closing setup does not require an engine operation or remove account data.
    let (host, nav, toasts) = new_host();
    let context = Context::default();
    let setup = super::show(&context, &nav, &toasts, Some(account.clone()));
    setup.close();
    wait_until(|| !host.is_visible());

    // A late saved identity remains registered when setup closes.
    let (host, nav, toasts) = new_host();
    let context = new_context(std::slice::from_ref(account));
    let setup = super::controller::Controller::closing_with_late_account(
        &context,
        &nav,
        &toasts,
        account.clone(),
    );
    wait_until(|| !host.is_visible());
    assert!(!setup.is_visible());

    // Incomplete registrations remain available in the dashboard after restart.
    let (host, nav, toasts) = new_host();
    let context = new_context(std::slice::from_ref(account));
    crate::application::navigation::show_accounts(
        &context,
        vec![account.clone()],
        &nav,
        &toasts,
        None,
        false,
    );
    wait_until(|| host.widget_name() == "drivesync-dashboard");
    assert!(host.is_visible());
    assert_eq!(visible_windows(), 1);
    assert!(contains(host.upcast_ref(), "dashboard-accounts"));
    host.close();
    wait_until(|| !host.is_visible());

    // Completion persists choices, mounts the dashboard, and survives a restart.
    let (host, nav, toasts) = new_host();
    let mut completed = account.clone();
    completed.id = drivesync_engine::AccountId("completed-fixture".into());
    let mut second = completed.clone();
    second.id = drivesync_engine::AccountId("additional-completed-fixture".into());
    second.provider_user_id = "additional-completed-subject".into();
    let context = new_context(&[completed.clone(), second.clone()]);
    let app = window
        .application()
        .and_downcast::<adw::Application>()
        .unwrap();
    host.set_application(Some(&app));
    crate::ui::preferences::install(&app, &nav, &toasts, &context);
    crate::ui::components::connection::install_action(&context, &nav, &toasts);
    gtk::glib::MainContext::default()
        .block_on(crate::services::configuration::remove(&completed.id))
        .unwrap();
    let local_path = gtk::glib::user_data_dir().join("completion-local");
    std::fs::create_dir_all(&local_path).unwrap();
    let local_uri = gtk::gio::File::for_path(&local_path).uri().to_string();
    let setup = super::controller::Controller::with_local_choice(
        &context,
        &nav,
        &toasts,
        completed.clone(),
        local_uri.clone(),
    );
    let nickname = find(&setup, "setup-account-nickname")
        .downcast::<adw::EntryRow>()
        .unwrap();
    nickname.set_text(" Trabalho ");
    find(&setup, "setup-choose-remote")
        .downcast::<gtk::Button>()
        .unwrap()
        .emit_clicked();
    let picker = remote_picker();
    let select =
        button_with_label(picker.upcast_ref(), &gettextrs::gettext("Select folder")).unwrap();
    wait_until(|| select.is_sensitive());
    select.emit_clicked();
    let next = find(&setup, "setup-continue")
        .downcast::<gtk::Button>()
        .unwrap();
    wait_until(|| next.is_sensitive());
    next.emit_clicked();
    if next.is_visible() && next.is_sensitive() {
        next.emit_clicked();
    }
    wait_until(|| next.widget_name() == "setup-start");
    assert!(find(&setup, "setup-review-account")
        .downcast::<adw::ActionRow>()
        .unwrap()
        .subtitle()
        .unwrap()
        .contains("Trabalho"));
    find(&setup, "setup-back")
        .downcast::<gtk::Button>()
        .unwrap()
        .emit_clicked();
    assert_eq!(nickname.text().as_str(), " Trabalho ");
    next.emit_clicked();
    if next.is_visible() && next.is_sensitive() {
        next.emit_clicked();
    }
    wait_until(|| next.widget_name() == "setup-start");
    let finish = find(&setup, "setup-start")
        .downcast::<gtk::Button>()
        .unwrap();
    std::fs::remove_dir(&local_path).unwrap();
    finish.emit_clicked();
    wait_until(|| finish.is_sensitive());
    assert_eq!(host.widget_name(), "drivesync-account-setup");
    assert!(gtk::glib::MainContext::default()
        .block_on(crate::services::configuration::load(&completed.id))
        .unwrap()
        .is_none());
    std::fs::create_dir(&local_path).unwrap();
    finish.emit_clicked();
    wait_until(|| host.widget_name() == "drivesync-dashboard");
    assert_dashboard_home(&setup);
    assert!(!contains(setup.upcast_ref(), "setup-continue"));
    assert_eq!(visible_windows(), 1);
    capture(&setup, "dashboard-completed");
    app.activate_action("preferences", None);
    wait_until(|| {
        nav.visible_page()
            .is_some_and(|p| p.widget_name() == "drivesync-preferences")
    });
    assert!(contains(setup.upcast_ref(), "preferences-accounts"));
    find(&setup, "preferences-back")
        .downcast::<gtk::Button>()
        .unwrap()
        .emit_clicked();
    wait_until(|| {
        nav.visible_page()
            .is_some_and(|p| contains(p.upcast_ref(), "dashboard-content"))
    });
    assert_dashboard_home(&setup);
    nav.activate_action("connection.open", None).unwrap();
    let additional = gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|window| window.downcast::<gtk::Window>().ok())
        .find(|window| window.widget_name() == "drivesync-account-setup")
        .unwrap();
    assert_eq!(host.widget_name(), "drivesync-dashboard");
    assert!(host.is_visible());
    assert!(contains(additional.upcast_ref(), "setup-continue"));
    assert_eq!(visible_windows(), 2);
    nav.activate_action("connection.open", None).unwrap();
    assert_eq!(visible_windows(), 2);
    additional.close();
    wait_until(|| !additional.is_visible());
    assert!(host.is_visible());
    assert_eq!(host.widget_name(), "drivesync-dashboard");
    assert_eq!(visible_windows(), 1);
    let additional = super::controller::Controller::with_local_choice(
        &context,
        &nav,
        &toasts,
        second.clone(),
        local_uri.clone(),
    );
    assert!(host.is_visible());
    find(&additional, "setup-choose-remote")
        .downcast::<gtk::Button>()
        .unwrap()
        .emit_clicked();
    let picker = remote_picker();
    let select =
        button_with_label(picker.upcast_ref(), &gettextrs::gettext("Select folder")).unwrap();
    wait_until(|| select.is_sensitive());
    select.emit_clicked();
    let next = find(&additional, "setup-continue")
        .downcast::<gtk::Button>()
        .unwrap();
    wait_until(|| next.is_sensitive());
    next.emit_clicked();
    assert_eq!(
        find_type::<gtk::Stack>(additional.upcast_ref())
            .unwrap()
            .visible_child_name()
            .as_deref(),
        Some("preferences")
    );
    let on_demand = find(&additional, "preferences-on-demand")
        .downcast::<adw::SwitchRow>()
        .unwrap();
    assert!(!on_demand.is_active());
    on_demand.set_active(true);
    let direction = find(&additional, "account-sync-direction")
        .downcast::<adw::ComboRow>()
        .unwrap();
    direction.set_selected(1);
    assert!(find(&additional, "account-confirm-deletions")
        .downcast::<adw::SwitchRow>()
        .unwrap()
        .is_active());
    next.emit_clicked();
    wait_until(|| next.widget_name() == "setup-start");
    find(&additional, "setup-start")
        .downcast::<gtk::Button>()
        .unwrap()
        .emit_clicked();
    wait_until(|| !additional.is_visible());
    assert!(host.is_visible());
    assert_eq!(host.widget_name(), "drivesync-dashboard");
    let saved = gtk::glib::MainContext::default()
        .block_on(crate::services::configuration::load(&second.id))
        .unwrap()
        .unwrap();
    assert!(saved.on_demand);
    assert_eq!(
        saved.preferences.direction,
        drivesync_engine::SynchronizationDirection::DownloadOnly
    );
    assert!(saved.preferences.confirm_deletions);
    crate::ui::preferences::show_account(&context, &nav, &toasts, second.id.clone());
    wait_until(|| contains(host.upcast_ref(), "account-sync-direction"));
    let direction = find(host.upcast_ref(), "account-sync-direction")
        .downcast::<adw::ComboRow>()
        .unwrap();
    let on_demand = find(host.upcast_ref(), "preferences-on-demand")
        .downcast::<adw::SwitchRow>()
        .unwrap();
    let propagation = find(host.upcast_ref(), "account-propagate-deletions")
        .downcast::<adw::SwitchRow>()
        .unwrap();
    let confirmation = find(host.upcast_ref(), "account-confirm-deletions")
        .downcast::<adw::SwitchRow>()
        .unwrap();
    assert_eq!(direction.selected(), 1);
    assert!(on_demand.is_active());
    assert!(confirmation.is_active());
    direction.set_selected(2);
    assert!(!on_demand.is_sensitive());
    propagation.set_active(false);
    assert!(!confirmation.is_sensitive());
    let save = find(host.upcast_ref(), "preferences-save-configuration");
    assert!(save.is_visible());
    save.prev_sibling()
        .unwrap()
        .downcast::<gtk::Button>()
        .unwrap()
        .emit_clicked();
    assert_eq!(direction.selected(), 1);
    assert!(on_demand.is_sensitive());
    assert!(propagation.is_active());
    assert!(confirmation.is_sensitive());
    assert!(!save.is_visible());
    capture(host.upcast_ref(), "account-preferences");
    assert_eq!(
        gtk::glib::MainContext::default()
            .block_on(crate::services::configuration::load(&second.id))
            .unwrap()
            .unwrap(),
        saved
    );
    assert!(gtk::glib::MainContext::default()
        .block_on(crate::services::configuration::load(&completed.id))
        .unwrap()
        .is_some());
    host.close();
    wait_until(|| !host.is_visible());
    let saved = gtk::glib::MainContext::default()
        .block_on(crate::services::configuration::load(&completed.id))
        .unwrap()
        .unwrap();
    assert_eq!(saved.local_uri, local_uri);
    let (host, nav, toasts) = new_host();
    completed.state = drivesync_engine::AccountState::ReauthorizationRequired;
    crate::application::navigation::show_accounts(
        &context,
        vec![completed.clone()],
        &nav,
        &toasts,
        None,
        false,
    );
    wait_until(|| {
        nav.visible_page()
            .is_some_and(|p| contains(p.upcast_ref(), "dashboard-content"))
    });
    assert!(!contains(host.upcast_ref(), "setup-continue"));
    assert!(gtk::glib::MainContext::default()
        .block_on(crate::services::configuration::load(&completed.id))
        .unwrap()
        .is_some());
    host.destroy();

    let (host, nav, toasts) = new_host();
    let existing = super::controller::Controller::with_completed_account(
        &context,
        &nav,
        &toasts,
        completed.clone(),
    );
    wait_until(|| host.widget_name() == "drivesync-dashboard");
    assert!(!contains(existing.upcast_ref(), "setup-continue"));
    assert_eq!(
        gtk::glib::MainContext::default()
            .block_on(crate::services::configuration::load(&completed.id))
            .unwrap(),
        Some(saved.clone())
    );
    host.close();
    wait_until(|| !host.is_visible());

    // Closing during the final commit waits without removing the completed record.
    let (host, nav, toasts) = new_host();
    let mut closing = account.clone();
    closing.id = drivesync_engine::AccountId("completion-close-fixture".into());
    let context = new_context(std::slice::from_ref(&closing));
    gtk::glib::MainContext::default()
        .block_on(crate::services::configuration::remove(&closing.id))
        .unwrap();
    let setup = super::controller::Controller::with_local_choice(
        &context,
        &nav,
        &toasts,
        closing.clone(),
        saved.local_uri.clone(),
    );
    find(&setup, "setup-choose-remote")
        .downcast::<gtk::Button>()
        .unwrap()
        .emit_clicked();
    let picker = remote_picker();
    let select =
        button_with_label(picker.upcast_ref(), &gettextrs::gettext("Select folder")).unwrap();
    wait_until(|| select.is_sensitive());
    select.emit_clicked();
    let next = find(&setup, "setup-continue")
        .downcast::<gtk::Button>()
        .unwrap();
    wait_until(|| next.is_sensitive());
    next.emit_clicked();
    if next.is_visible() && next.is_sensitive() {
        next.emit_clicked();
    }
    wait_until(|| next.widget_name() == "setup-start");
    find(&setup, "setup-start")
        .downcast::<gtk::Button>()
        .unwrap()
        .emit_clicked();
    setup.close();
    assert!(host.is_visible());
    wait_until(|| !host.is_visible());
    assert!(gtk::glib::MainContext::default()
        .block_on(crate::services::configuration::load(&closing.id))
        .unwrap()
        .is_some());
}
fn assert_dashboard_home(window: &gtk::Window) {
    let content = find(window, "dashboard-content")
        .downcast::<adw::Clamp>()
        .unwrap();
    let stack = content.child().unwrap().downcast::<gtk::Stack>().unwrap();
    assert_eq!(stack.visible_child_name().as_deref(), Some("home"));
    assert!(contains(
        stack.visible_child().unwrap().upcast_ref(),
        "dashboard-home"
    ));
}

fn new_host() -> (adw::Window, adw::NavigationView, adw::ToastOverlay) {
    let nav = adw::NavigationView::new();
    nav.add(&adw::NavigationPage::new(
        &gtk::Box::new(gtk::Orientation::Vertical, 0),
        "Fixture",
    ));
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&nav));
    let host = adw::Window::builder()
        .content(&toasts)
        .default_width(680)
        .default_height(620)
        .build();
    host.present();
    (host, nav, toasts)
}
fn new_context(accounts: &[Account]) -> Context {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let context = Context::default();
    let directory = gtk::glib::user_data_dir()
        .join(format!("setup-fixture-{}", gtk::glib::uuid_string_random()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let records: serde_json::Map<String, serde_json::Value> = accounts.iter().map(|account| (
        account.id.0.clone(),
        serde_json::json!({"account":account,"key":format!("google:{}:fixture", account.id.0)}),
    )).collect();
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(directory.join("accounts.json"))
        .unwrap();
    serde_json::to_writer(file, &serde_json::json!({
        "version":0,"application":"com.rtosta.DriveSync.SetupFixture","records":records,"intent":null,
    })).unwrap();
    let engine = gtk::glib::MainContext::default()
        .block_on(drivesync_engine::Engine::open(
            drivesync_engine::EngineConfig {
                data_directory: directory,
                application_id: "com.rtosta.DriveSync.SetupFixture".into(),
                google_oauth_file: None,
            },
        ))
        .unwrap();
    *context.engine.borrow_mut() = Some(crate::client::EngineClient::in_process(engine));
    context
}
fn visible_windows() -> usize {
    gtk::Window::list_toplevels()
        .into_iter()
        .filter(|window| window.is_visible())
        .count()
}

fn find(window: &gtk::Window, name: &str) -> gtk::Widget {
    fn search(widget: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
        if widget.widget_name() == name {
            return Some(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            if let Some(found) = search(&widget, name) {
                return Some(found);
            }
            child = widget.next_sibling();
        }
        None
    }
    search(window.upcast_ref(), name).unwrap_or_else(|| panic!("missing widget {name}"))
}
fn find_type<T: IsA<gtk::Widget> + gtk::glib::object::IsClass>(widget: &gtk::Widget) -> Option<T> {
    if let Ok(value) = widget.clone().downcast::<T>() {
        return Some(value);
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(found) = find_type::<T>(&widget) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

fn wait_until(condition: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !condition() {
        assert!(
            std::time::Instant::now() < deadline,
            "setup operation timed out"
        );
        let loop_ = gtk::glib::MainLoop::new(None, false);
        let finish = loop_.clone();
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(10), move || {
            finish.quit()
        });
        loop_.run();
    }
}

fn collect_checks(widget: &gtk::Widget, result: &mut Vec<gtk::CheckButton>) {
    if let Ok(check) = widget.clone().downcast::<gtk::CheckButton>() {
        result.push(check);
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        collect_checks(&widget, result);
        child = widget.next_sibling();
    }
}

fn contains(widget: &gtk::Widget, name: &str) -> bool {
    if widget.widget_name() == name {
        return true;
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if contains(&widget, name) {
            return true;
        }
        child = widget.next_sibling();
    }
    false
}
fn answer_confirmation(response: &str) {
    let (window, dialog) = gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|window| window.downcast::<adw::Window>().ok())
        .find_map(|window| {
            let dialog = window
                .visible_dialog()?
                .downcast::<adw::AlertDialog>()
                .ok()?;
            Some((window, dialog))
        })
        .expect("account disconnect confirmation");
    dialog.emit_by_name::<()>("response", &[&response]);
    dialog.force_close();
    wait_until(|| window.visible_dialog().is_none());
}

fn remote_picker() -> gtk::Window {
    gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
        .find(|window| window.has_css_class("remote-folder-picker") && window.is_visible())
        .expect("remote picker must be visible")
}
fn button_with_label(widget: &gtk::Widget, label: &str) -> Option<gtk::Button> {
    if let Ok(button) = widget.clone().downcast::<gtk::Button>() {
        if button.label().as_deref() == Some(label) {
            return Some(button);
        }
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(button) = button_with_label(&widget, label) {
            return Some(button);
        }
        child = widget.next_sibling();
    }
    None
}

/// Compares actual positions after the page transition settles.
fn header_centers(window: &gtk::Window, step: &str) -> (f32, f32) {
    let artwork = find(window, &format!("setup-{step}-artwork"));
    let title = find(window, &format!("setup-{step}-title"));
    let artwork = artwork.compute_bounds(window).unwrap();
    let title = title.compute_bounds(window).unwrap();
    (
        artwork.x() + artwork.width() / 2.0,
        title.x() + title.width() / 2.0,
    )
}

pub(crate) fn capture_setup_page(window: &adw::Window, name: &str) {
    if let Ok(directory) = std::env::var("DRIVESYNC_UI_PREVIEW_DIR") {
        let settle = gtk::glib::MainLoop::new(None, false);
        let done = settle.clone();
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(300), move || {
            done.quit()
        });
        settle.run();
        let snapshot = gtk::Snapshot::new();
        gtk::WidgetPaintable::new(Some(window)).snapshot(
            &snapshot,
            f64::from(window.width()),
            f64::from(window.height()),
        );
        let node = snapshot.to_node().expect("setup guide renders");
        std::fs::create_dir_all(&directory).unwrap();
        window
            .renderer()
            .unwrap()
            .render_texture(&node, None)
            .save_to_png(std::path::PathBuf::from(directory).join(format!("{name}.png")))
            .unwrap();
    }
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn personal_credentials_presentation() {
    assert!(crate::application::config().google_oauth_file.is_none());
    if let Ok(directory) = std::env::var("DRIVESYNC_UI_LOCALE_DIR") {
        crate::core::i18n::init();
        gettextrs::bindtextdomain("drivesync", directory).unwrap();
    }
    adw::init().unwrap();
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    let window = adw::Window::new();
    let providers = crate::services::setup::list_providers();
    let view = SetupDialog::new(window.upcast_ref(), &providers);
    window.set_content(Some(view.widget()));
    window.present();
    let mut state = SetupState::default();
    state.select_provider(providers[0].clone());
    state.step = Step::Credentials;
    view.render(&state);
    let create = find(window.upcast_ref(), "setup-create-credentials")
        .downcast::<gtk::Button>()
        .unwrap();
    let import = find(window.upcast_ref(), "setup-import-credentials")
        .downcast::<gtk::Button>()
        .unwrap();
    assert!(create.is_visible() && import.is_visible());
    assert!(!create.is_sensitive() && !import.is_sensitive());
    let read = find(window.upcast_ref(), "google-setup-guide-read")
        .downcast::<gtk::CheckButton>()
        .unwrap();
    capture_setup_page(&window, "personal-setup-guide");
    read.set_active(true);
    assert!(create.is_sensitive() && import.is_sensitive());
    read.set_active(false);
    assert!(!create.is_sensitive() && !import.is_sensitive());
    read.set_active(true);
    assert!(!find(window.upcast_ref(), "setup-connect").is_visible());
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let observed = events.clone();
    view.on_event(std::rc::Rc::new(move |event| {
        observed.borrow_mut().push(match event {
            super::dialog::Event::CreateCredentials => "create",
            super::dialog::Event::ImportCredentials => "import",
            super::dialog::Event::Back => "back",
            _ => "other",
        });
    }));
    create.emit_clicked();
    import.emit_clicked();
    assert_eq!(*events.borrow(), ["create", "import"]);
    state.step = Step::Connection;
    state.busy = true;
    state.signing_in = true;
    view.render(&state);
    assert!(!create.is_sensitive() && !import.is_sensitive());
    assert!(!read.is_sensitive());
    assert!(find(window.upcast_ref(), "setup-connect").is_visible());
    state.signing_in = false;
    state.busy = false;
    state.step = Step::Activation;
    view.render(&state);
    assert!(
        gtk::IconTheme::for_display(&gtk::prelude::WidgetExt::display(&window))
            .has_icon("adw-external-link-symbolic")
    );
    let activation = find(window.upcast_ref(), "setup-activate-api");
    assert!(activation.is_visible() && activation.is_sensitive());
    let next = find(window.upcast_ref(), "setup-continue")
        .downcast::<gtk::Button>()
        .unwrap();
    assert_eq!(
        next.label().as_deref(),
        Some(gettextrs::gettext("I've enabled it — verify").as_str())
    );
    assert!(!next.is_sensitive());
    state.account = Some(Account {
        id: drivesync_engine::AccountId("activation-preview".into()),
        provider: providers[0].id.clone(),
        provider_user_id: "preview".into(),
        email: None,
        display_name: None,
        state: drivesync_engine::AccountState::Connected,
        created_at: drivesync_engine::Timestamp { unix_millis: 0 },
        updated_at: drivesync_engine::Timestamp { unix_millis: 0 },
    });
    view.render(&state);
    assert!(next.is_sensitive());
    capture_setup_page(&window, "api-activation");
    let page = find(window.upcast_ref(), "setup-activation-page");
    let bounds = page.compute_bounds(&window).unwrap();
    assert!(bounds.width() <= 760.0);
    assert!(!find(window.upcast_ref(), "setup-feedback").is_visible());
    state.busy = true;
    state.feedback = gettextrs::gettext("Checking Google Drive API activation…");
    view.render(&state);
    assert!(!activation.is_sensitive() && !next.is_sensitive());
    assert!(find(window.upcast_ref(), "setup-activation-status").is_visible());
    capture_setup_page(&window, "api-activation-checking");
    state.busy = false;
    state.feedback = gettextrs::gettext("Google Drive API is not active yet. Click Enable in Google Cloud, wait a few minutes, then try again.");
    view.render(&state);
    assert!(activation.is_sensitive() && next.is_sensitive());
    window.set_default_size(1440, 1000);
    capture_setup_page(&window, "api-activation-retry-large");
    assert!(page.compute_bounds(&window).unwrap().width() <= 760.0);

    let back = find(window.upcast_ref(), "setup-back")
        .downcast::<gtk::Button>()
        .unwrap();
    assert!(back.is_visible() && back.is_sensitive());
    back.emit_clicked();
    let account = state.account.clone();
    let root = crate::ui::components::remote_folder_picker::MockFolderSource::default().root();
    state.remote_folder = Some(
        crate::ui::components::remote_folder_picker::RemoteFolderLocation {
            folder: root.clone(),
            path: vec![root],
        },
    );
    state.draft.local_uri = Some("file:///tmp/GoogleDrive".into());
    state.feedback.clear();
    for (width, height) in [(900, 720), (1200, 900), (1600, 1100)] {
        window.set_default_size(width, height);
        for step in [
            Step::Provider,
            Step::Credentials,
            Step::Connection,
            Step::Activation,
            Step::Mode,
            Step::Folders,
            Step::Preferences,
            Step::Review,
        ] {
            state.step = step;
            state.account = if matches!(step, Step::Provider | Step::Credentials | Step::Connection)
            {
                None
            } else {
                account.clone()
            };
            view.render(&state);
            capture_setup_page(&window, &format!("setup-{}-{width}x{height}", step.name()));
            let name = if step == Step::Credentials {
                "connection"
            } else {
                step.name()
            };
            let page = find(window.upcast_ref(), &format!("setup-{name}-page"));
            let scroll = find(window.upcast_ref(), &format!("setup-{name}-scroll"))
                .downcast::<gtk::ScrolledWindow>()
                .unwrap();
            let page_bounds = page.compute_bounds(&window).unwrap();
            let viewport = scroll.compute_bounds(&window).unwrap();
            let center_x = |bounds: gtk::graphene::Rect| bounds.x() + bounds.width() / 2.0;
            assert!(
                (center_x(page_bounds) - center_x(viewport)).abs() <= 2.0,
                "{step:?}: content must remain horizontally centered at {width}x{height}"
            );
            if page_bounds.height() + 32.0 < viewport.height() {
                let center_y = |bounds: gtk::graphene::Rect| bounds.y() + bounds.height() / 2.0;
                assert!(
                    (center_y(page_bounds) - center_y(viewport)).abs() <= 2.0,
                    "{step:?}: content must remain vertically centered at {width}x{height}"
                );
            } else {
                assert!(scroll.vadjustment().upper() >= scroll.vadjustment().page_size());
            }
            assert!(
                page_bounds.x() >= viewport.x(),
                "{step:?}: content must not overflow horizontally"
            );
            assert!(page_bounds.x() + page_bounds.width() <= viewport.x() + viewport.width() + 1.0);
            let cancel = find(window.upcast_ref(), "setup-disconnect")
                .compute_bounds(&window)
                .unwrap();
            assert!(cancel.x() <= 25.0);
            if step != Step::Provider {
                let back = find(window.upcast_ref(), "setup-back")
                    .compute_bounds(&window)
                    .unwrap();
                assert!(back.x() > cancel.x() + cancel.width());
            }
        }
    }
    window.destroy();
}

#[test]
#[ignore = "Requires an isolated GTK display and data directory"]
fn existing_account_folder_editor_preserves_saved_configuration_on_cancel() {
    use drivesync_engine::{AccountId, AccountState, ProviderId, Timestamp};
    adw::init().unwrap();
    let account = Account {
        id: AccountId(format!(
            "folder-editor-fixture-{}",
            gtk::glib::uuid_string_random()
        )),
        provider: ProviderId("google".into()),
        provider_user_id: "folder-editor".into(),
        display_name: Some("Fixture".into()),
        email: None,
        state: AccountState::Connected,
        created_at: Timestamp { unix_millis: 0 },
        updated_at: Timestamp { unix_millis: 0 },
    };
    let saved = crate::services::configuration::Configuration {
        account_id: account.id.clone(),
        local_uri: "file:///tmp/folder-editor".into(),
        local_display_path: "/tmp/folder-editor".into(),
        remote_id: "remote-folder".into(),
        remote_path: "My Drive / Existing".into(),
        folders: Vec::new(),
        on_demand: true,
        preferences: Default::default(),
    };
    gtk::glib::MainContext::default()
        .block_on(crate::services::configuration::seed_for_test(&saved));
    let (host, nav, toasts) = new_host();
    let context = new_context(std::slice::from_ref(&account));
    let editor = super::show_folders(&context, &nav, &toasts, account.clone());
    let remote = find(&editor, "setup-remote-folder")
        .downcast::<adw::ActionRow>()
        .unwrap();
    wait_until(|| remote.subtitle().as_deref() == Some(saved.remote_path.as_str()));
    assert!(!find(&editor, "setup-back").is_visible());
    assert!(!find(&editor, "setup-account-nickname").is_visible());
    let save = find(&editor, "setup-continue")
        .downcast::<gtk::Button>()
        .unwrap();
    assert_eq!(
        save.label().as_deref(),
        Some(gettextrs::gettext("Save").as_str())
    );
    assert!(save.is_sensitive());
    find(&editor, "setup-disconnect")
        .downcast::<gtk::Button>()
        .unwrap()
        .emit_clicked();
    wait_until(|| !editor.is_visible());
    let current = gtk::glib::MainContext::default()
        .block_on(crate::services::configuration::load(&account.id))
        .unwrap();
    assert_eq!(current, Some(saved));
    let accounts = gtk::glib::MainContext::default()
        .block_on(
            context
                .engine
                .borrow()
                .as_ref()
                .unwrap()
                .list_accounts(drivesync_engine::ListAccountsRequest { provider: None }),
        )
        .unwrap();
    assert!(accounts.accounts.iter().any(|item| item.id == account.id));
    host.close();
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn setup_adapts_to_narrow_windows_and_large_text() {
    if let Ok(directory) = std::env::var("DRIVESYNC_UI_LOCALE_DIR") {
        crate::core::i18n::init();
        gettextrs::bindtextdomain("drivesync", directory).unwrap();
    }
    adw::init().unwrap();
    let settings = gtk::Settings::default().unwrap();
    settings.set_gtk_enable_animations(false);
    let providers = crate::services::setup::list_providers();
    let window = adw::Window::new();
    let view = SetupDialog::new(window.upcast_ref(), &providers);
    window.set_content(Some(view.widget()));
    let mut state = SetupState {
        provider: Some(providers[0].clone()),
        account: Some(Account {
            id: drivesync_engine::AccountId("adaptive-fixture".into()),
            provider: providers[0].id.clone(),
            provider_user_id: "fixture".into(),
            email: Some("a-long-account-name-for-layout-testing@example.com".into()),
            display_name: None,
            state: drivesync_engine::AccountState::Connected,
            created_at: drivesync_engine::Timestamp { unix_millis: 0 },
            updated_at: drivesync_engine::Timestamp { unix_millis: 0 },
        }),
        ..Default::default()
    };
    for (scheme, theme) in [
        (adw::ColorScheme::ForceLight, "light"),
        (adw::ColorScheme::ForceDark, "dark"),
    ] {
        adw::StyleManager::default().set_color_scheme(scheme);
        for (width, font) in [(360, "Sans 11"), (480, "Sans 16"), (1024, "Sans 11")] {
            settings.set_gtk_font_name(Some(font));
            window.set_default_size(width, 600);
            window.present();
            for step in [
                Step::Provider,
                Step::Credentials,
                Step::Activation,
                Step::Mode,
                Step::Folders,
                Step::Preferences,
                Step::Review,
            ] {
                state.step = step;
                view.render(&state);
                capture_setup_page(
                    &window,
                    &format!("adaptive-{theme}-{width}-{}", step.name()),
                );
                assert!(
                    window.width() <= width,
                    "{} requires {}px at {width}px",
                    step.name(),
                    window.width()
                );
                let next = find(window.upcast_ref(), "setup-continue");
                if next.is_visible() {
                    let bounds = next.compute_bounds(&window).unwrap();
                    assert!(
                        bounds.x() >= 0.0 && bounds.x() + bounds.width() <= window.width() as f32
                    );
                }
            }
            state.step = Step::Provider;
            view.render(&state);
            let mut checks = Vec::new();
            collect_checks(
                find(window.upcast_ref(), "setup-provider-page").upcast_ref(),
                &mut checks,
            );
            assert!(checks[0].grab_focus());
            let focus = gtk::prelude::GtkWindowExt::focus(&window).unwrap();
            assert!(focus == checks[0] || focus.is_ancestor(&checks[0]));
            checks[0].set_active(false);
            checks[0].activate();
            assert!(checks[0].is_active());
        }
    }
    window.destroy();
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn saved_setup_that_did_not_start_stays_open_with_its_cause() {
    use crate::services::configuration::{self, Start};
    use drivesync_engine::{AccountId, AccountState, ProviderId, Timestamp};
    if let Ok(directory) = std::env::var("DRIVESYNC_UI_LOCALE_DIR") {
        crate::core::i18n::init();
        gettextrs::bindtextdomain("drivesync", directory).unwrap();
    }
    adw::init().unwrap();
    let account = Account {
        id: AccountId(format!("start-fixture-{}", gtk::glib::uuid_string_random())),
        provider: ProviderId("google".into()),
        provider_user_id: "start".into(),
        display_name: None,
        email: Some("person@example.com".into()),
        state: AccountState::Connected,
        created_at: Timestamp { unix_millis: 0 },
        updated_at: Timestamp { unix_millis: 0 },
    };
    let folder = gtk::glib::user_data_dir().join(&account.id.0);
    std::fs::create_dir_all(&folder).unwrap();
    let cause = gettextrs::gettext("This account or folder is already being synchronized by another DriveSync instance or account. Stop the other synchronization and try again.");
    let (host, nav, toasts) = new_host();
    let context = new_context(std::slice::from_ref(&account));
    let setup = super::controller::Controller::with_first_start(
        &context,
        &nav,
        &toasts,
        account.clone(),
        gtk::gio::File::for_path(&folder).uri().into(),
        Start::Blocked(cause.clone()),
        7,
    );
    find(&setup, "setup-choose-remote")
        .downcast::<gtk::Button>()
        .unwrap()
        .emit_clicked();
    let picker = remote_picker();
    let select =
        button_with_label(picker.upcast_ref(), &gettextrs::gettext("Select folder")).unwrap();
    wait_until(|| select.is_sensitive());
    select.emit_clicked();
    let next = find(&setup, "setup-continue")
        .downcast::<gtk::Button>()
        .unwrap();
    wait_until(|| next.is_sensitive());
    next.emit_clicked();
    next.emit_clicked();
    wait_until(|| next.widget_name() == "setup-start" && next.is_sensitive());

    // Nothing is saved while the user has not accepted mixing two cloud folders.
    next.emit_clicked();
    wait_until(|| contains(setup.upcast_ref(), "mixed-folders-confirmation"));
    capture_setup_page(&host, "setup-mixed-folders");
    assert!(gtk::glib::MainContext::default()
        .block_on(configuration::load(&account.id))
        .unwrap()
        .is_none());
    find(&setup, "mixed-folders-confirmation")
        .downcast::<adw::AlertDialog>()
        .unwrap()
        .emit_by_name::<()>("response", &[&"continue"]);
    let feedback = find(&setup, "setup-feedback")
        .downcast::<gtk::Label>()
        .unwrap();
    wait_until(|| feedback.label().contains(&cause) && next.is_sensitive());
    assert!(feedback.is_visible());
    assert_eq!(host.widget_name(), "drivesync-account-setup");
    assert!(gtk::glib::MainContext::default()
        .block_on(configuration::load(&account.id))
        .unwrap()
        .is_some());
    capture_setup_page(&host, "setup-saved-not-started");

    // The folders can be corrected and the same setup finished.
    find(&setup, "setup-back")
        .downcast::<gtk::Button>()
        .unwrap()
        .emit_clicked();
    wait_until(|| next.widget_name() == "setup-continue");
    next.emit_clicked();
    wait_until(|| next.widget_name() == "setup-start" && next.is_sensitive());
    assert!(!feedback.is_visible());
    next.emit_clicked();
    wait_until(|| host.widget_name() == "drivesync-dashboard");
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn folders_are_selected_one_by_one() {
    use crate::ui::components::remote_folder_picker::{
        MockFolderSource, RemoteFolderLocation, RemoteFolderPickerResult,
    };
    if let Ok(directory) = std::env::var("DRIVESYNC_UI_LOCALE_DIR") {
        crate::core::i18n::init();
        gettextrs::bindtextdomain("drivesync", directory).unwrap();
    }
    adw::init().unwrap();
    let providers = crate::services::setup::list_providers();
    let window = adw::Window::builder()
        .default_width(760)
        .default_height(680)
        .build();
    let view = SetupDialog::new(window.upcast_ref(), &providers);
    window.set_content(Some(view.widget()));
    window.present();
    let state = std::rc::Rc::new(std::cell::RefCell::new(SetupState {
        provider: Some(providers[0].clone()),
        account: Some(Account {
            id: drivesync_engine::AccountId("selected-fixture".into()),
            provider: providers[0].id.clone(),
            provider_user_id: "fixture".into(),
            email: Some("alex@example.com".into()),
            display_name: None,
            state: drivesync_engine::AccountState::Connected,
            created_at: drivesync_engine::Timestamp { unix_millis: 0 },
            updated_at: drivesync_engine::Timestamp { unix_millis: 0 },
        }),
        step: Step::Mode,
        ..Default::default()
    }));
    let (chosen, asked) = (state.clone(), std::rc::Rc::new(std::cell::Cell::new(0)));
    let choices = asked.clone();
    view.on_event(std::rc::Rc::new(move |event| match event {
        super::dialog::Event::SelectFolders(selected) => {
            chosen.borrow_mut().choose_mode(selected);
        }
        super::dialog::Event::RemoveFolder(id) => {
            chosen.borrow_mut().folders.retain(|folder| folder.id != id);
        }
        super::dialog::Event::PlaceFolder(id) => {
            let mut state = chosen.borrow_mut();
            let mut folders = state.folders.iter_mut();
            let folder = folders.find(|folder| folder.id == id).unwrap();
            folder.keep_in(crate::services::configuration::LocalFolder {
                uri: "file:///home/alex/Pictures".into(),
                display_path: "/home/alex/Pictures".into(),
            });
        }
        super::dialog::Event::ReplaceFolder(id) => {
            chosen.borrow_mut().replaced_folder = Some(id);
        }
        super::dialog::Event::ChooseRemote => choices.set(choices.get() + 1),
        _ => {}
    }));
    view.render(&state.borrow());
    let next = find(window.upcast_ref(), "setup-continue");
    assert!(next.is_sensitive());
    capture_setup_page(&window, "selected-mode-single");
    find(window.upcast_ref(), "setup-mode-selected-choice")
        .downcast::<gtk::CheckButton>()
        .unwrap()
        .set_active(true);
    assert!(state.borrow().select_folders);
    capture_setup_page(&window, "selected-mode-selected");

    state.borrow_mut().step = Step::Folders;
    state.borrow_mut().draft.local_uri = Some("file:///home/alex/DriveSync/Personal".into());
    view.render(&state.borrow());
    assert!(!next.is_sensitive());
    assert!(!find(window.upcast_ref(), "setup-remote-folder").is_mapped());
    capture_setup_page(&window, "selected-folders-empty");
    find(window.upcast_ref(), "selected-folders-add")
        .downcast::<adw::ButtonRow>()
        .unwrap()
        .emit_by_name::<()>("activated", &[]);
    assert_eq!(asked.get(), 1);

    let root = MockFolderSource::default().root();
    let choose = |id: &str, names: &[&str]| {
        let path: Vec<_> = std::iter::once(root.clone())
            .chain(names.iter().map(|name| {
                let mut folder = root.clone();
                folder.id.0 = format!("{id}-{name}");
                folder.name = (*name).into();
                folder
            }))
            .collect();
        let folder = path.last().unwrap().clone();
        let mut state = state.borrow_mut();
        let account = state.account.as_ref().unwrap().id.clone();
        let generation = state.generation;
        state.finish_remote_choice(
            generation,
            &account,
            RemoteFolderPickerResult::Selected(RemoteFolderLocation { folder, path }),
        );
    };
    choose("a", &["Photos"]);
    choose("b", &["Trips", "Photos"]);
    choose("a", &["Photos"]);
    assert_eq!(state.borrow().folders.len(), 2);
    assert!(!state.borrow().feedback.is_empty());
    choose("c", &["Projects"]);
    assert!(state.borrow().feedback.is_empty());
    view.render(&state.borrow());
    assert!(next.is_sensitive());
    capture_setup_page(&window, "selected-folders-list");
    let labelled =
        |label: &str, folder: &str| gettextrs::gettext(label).replace("{folder}", folder);
    let tip = labelled("Choose the local folder of {folder}", "Photos");
    let place = button_with_tooltip(window.upcast_ref(), &tip);
    place.unwrap().emit_clicked();
    view.render(&state.borrow());
    let places = |state: &SetupState| -> Vec<_> {
        let folders = state.folders.iter();
        folders.map(|folder| folder.display_path("/x")).collect()
    };
    assert_eq!(
        places(&state.borrow()),
        ["/home/alex/Pictures", "/x/Photos (2)", "/x/Projects"]
    );
    capture_setup_page(&window, "selected-folders-placed");
    let tip = labelled("Choose the remote folder of {folder}", "Projects");
    let replace = button_with_tooltip(window.upcast_ref(), &tip);
    replace.unwrap().emit_clicked();
    choose("d", &["Work"]);
    view.render(&state.borrow());
    assert_eq!(places(&state.borrow())[2], "/x/Work");
    let remove = button_with_tooltip(
        window.upcast_ref(),
        &labelled("Remove {folder}", "Photos (2)"),
    )
    .unwrap();
    remove.emit_clicked();
    let names: Vec<_> = state
        .borrow()
        .folders
        .iter()
        .map(|f| f.name.clone())
        .collect();
    assert_eq!(names, ["Photos", "Work"]);
    state.borrow_mut().step = Step::Review;
    view.render(&state.borrow());
    capture_setup_page(&window, "selected-review");

    // Only the folders of the list say where they are kept.
    assert!(!find(window.upcast_ref(), "setup-choose-local").is_mapped());
    state.borrow_mut().step = Step::Folders;
    state.borrow_mut().folders_only = true;
    view.render(&state.borrow());
    assert!(!find(window.upcast_ref(), "setup-choose-local").is_mapped());
    capture_setup_page(&window, "selected-folders-edit");
    window.close();
}

fn button_with_tooltip(widget: &gtk::Widget, text: &str) -> Option<gtk::Button> {
    if let Some(button) = widget.downcast_ref::<gtk::Button>() {
        if button.tooltip_text().is_some_and(|tip| tip.contains(text)) {
            return Some(button.clone());
        }
    }
    let mut child = widget.first_child();
    while let Some(current) = child {
        if let Some(found) = button_with_tooltip(&current, text) {
            return Some(found);
        }
        child = current.next_sibling();
    }
    None
}
