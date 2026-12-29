//! In-window preferences navigation built with libadwaita components.
use super::{ColorScheme, Preferences, Theme};
use adw::{gtk, prelude::*};
use gettextrs::gettext;
use std::{cell::Cell, rc::Rc};

/// Applies the stored color scheme and theme and registers `app.preferences` (Ctrl+,).
pub(crate) fn install(
    app: &adw::Application,
    navigation: &adw::NavigationView,
    toasts: &adw::ToastOverlay,
    context: &crate::application::Context,
) {
    adw::StyleManager::default()
        .set_color_scheme(super::appearance(Preferences::load().color_scheme));
    crate::ui::theme::install();
    for (name, section) in [
        ("preferences", "general"),
        ("desktop-integration", "desktop"),
        ("folder-access", "folder-access"),
    ] {
        let action = gtk::gio::SimpleAction::new(name, None);
        let weak_navigation = navigation.downgrade();
        let weak_toasts = toasts.downgrade();
        let context = context.clone();
        action.connect_activate(move |_, _| {
            let (Some(nav), Some(toasts)) = (weak_navigation.upgrade(), weak_toasts.upgrade())
            else {
                return;
            };
            if nav.root().is_none() || !nav.is_sensitive() {
                return;
            }
            if let Some(page) = nav.visible_page() {
                if page.widget_name() == "drivesync-preferences" {
                    return;
                }
            }
            nav.push(&build_with_context(&context, &nav, &toasts, None, section));
        });
        app.add_action(&action);
    }
    app.set_accels_for_action("app.preferences", &["<Primary>comma"]);
}

/// Builds the preferences submenu and its content inside the main navigation.
#[cfg(test)]
pub(crate) fn build(
    navigation: &adw::NavigationView,
    toasts: &adw::ToastOverlay,
) -> adw::NavigationPage {
    build_with_context(
        &crate::application::Context::default(),
        navigation,
        toasts,
        None,
        "general",
    )
}
fn build_with_context(
    context: &crate::application::Context,
    navigation: &adw::NavigationView,
    toasts: &adw::ToastOverlay,
    selected_account: Option<drivesync_engine::AccountId>,
    selected_section: &str,
) -> adw::NavigationPage {
    let split = adw::NavigationSplitView::builder()
        .min_sidebar_width(220.0)
        .max_sidebar_width(280.0)
        .sidebar_width_fraction(0.3)
        .build();
    split.set_widget_name("preferences-split");
    let sidebar = adw::ToolbarView::new();
    let sidebar_header = adw::HeaderBar::new();
    sidebar_header.set_show_back_button(false);
    let back = gtk::Button::from_icon_name("go-previous-symbolic");
    back.set_widget_name("preferences-back");
    back.set_tooltip_text(Some(&gettextrs::gettext("Back")));
    let weak_navigation = navigation.downgrade();
    back.connect_clicked(move |_| {
        if let Some(nav) = weak_navigation.upgrade() {
            nav.pop();
        }
    });
    sidebar_header.pack_start(&back);
    sidebar.add_top_bar(&sidebar_header);
    let sidebar_content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let search = gtk::SearchEntry::builder()
        .placeholder_text(gettext("Search Preferences"))
        .margin_top(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    search.set_widget_name("preferences-search");
    sidebar_content.append(&search);
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .activate_on_single_click(true)
        .css_classes(["navigation-sidebar"])
        .build();
    list.set_widget_name("preferences-list");
    sidebar_content.append(&list);
    let no_results = adw::StatusPage::builder()
        .title(gettext("No matching preferences"))
        .css_classes(["compact"])
        .icon_name("system-search-symbolic")
        .description(gettext("Try a different search."))
        .margin_top(12)
        .visible(false)
        .build();
    sidebar_content.append(&no_results);
    let sidebar_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&sidebar_content)
        .build();
    sidebar.set_content(Some(&sidebar_scroll));
    split.set_sidebar(Some(&adw::NavigationPage::new(
        &sidebar,
        &gettextrs::gettext("Preferences"),
    )));

    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    split
        .bind_property("collapsed", &header, "show-back-button")
        .sync_create()
        .build();
    toolbar.add_top_bar(&header);
    let pages = gtk::Stack::new();
    pages.set_widget_name("preferences-pages");
    toolbar.set_content(Some(&pages));
    let content = adw::NavigationPage::new(&toolbar, &gettext("General"));
    split.set_content(Some(&content));

    let current = Preferences::load();
    let general_page = adw::PreferencesPage::new();
    let appearance = adw::PreferencesGroup::builder()
        .title(gettext("Appearance"))
        .build();
    let theme = choice(
        "preferences-theme",
        &gettext("Theme"),
        &gettext("Choose the look of DriveSync"),
        &Theme::ALL.map(|theme| gettext(theme.label())),
        Theme::ALL.iter().position(|theme| *theme == current.theme),
    );
    appearance.add(&theme);
    let scheme = choice(
        "preferences-color-scheme",
        &gettext("Color Scheme"),
        &gettext("Choose between the system setting, light or dark"),
        &ColorScheme::ALL.map(|scheme| gettext(scheme.label())),
        ColorScheme::ALL
            .iter()
            .position(|scheme| *scheme == current.color_scheme),
    );
    appearance.add(&scheme);
    let activity = switch(
        "preferences-activity-sidebar",
        &gettext("Show Recent Activity"),
        &gettext("Show the recent activity sidebar on the dashboard"),
        current.activity_sidebar_visible,
    );
    appearance.add(&activity);
    general_page.add(&appearance);

    let startup = adw::PreferencesGroup::builder()
        .title(gettext("Startup"))
        .description(gettext(
            "Automatic startup requires permission from your desktop.",
        ))
        .build();
    let autostart = switch(
        "preferences-autostart",
        &gettext("Start at Login"),
        &gettext("Start DriveSync automatically when you log in"),
        current.autostart,
    );
    startup.add(&autostart);
    let start_hidden = switch(
        "preferences-start-in-background",
        &gettext("Start in Background"),
        &gettext("Don't show the main window when starting automatically"),
        current.start_in_background,
    );
    autostart
        .bind_property("active", &start_hidden, "sensitive")
        .sync_create()
        .build();
    startup.add(&start_hidden);
    general_page.add(&startup);

    let background = adw::PreferencesGroup::builder()
        .title(gettext("Background"))
        .description(gettext("DriveSync can continue running after the window is closed when background execution is allowed."))
        .build();
    let close_actions = [gettext("Continue in Background"), gettext("Quit DriveSync")];
    let close_model = gtk::StringList::new(&close_actions.each_ref().map(String::as_str));
    let close_action = adw::ComboRow::builder()
        .title(gettext("When the Window Is Closed"))
        .subtitle(gettext("Quitting from the menu always stops DriveSync"))
        .model(&close_model)
        .selected(if current.keep_running { 0 } else { 1 })
        .build();
    close_action.set_widget_name("preferences-close-action");
    background.add(&close_action);
    let confirm_quit = switch(
        "preferences-confirm-quit",
        &gettext("Confirm Quit During Synchronization"),
        &gettext("Ask before quitting while operations are in progress"),
        current.confirm_quit_while_synchronizing,
    );
    background.add(&confirm_quit);
    general_page.add(&background);

    let window_group = adw::PreferencesGroup::builder()
        .title(gettext("Window"))
        .build();
    let restore_size = switch(
        "preferences-restore-size",
        &gettext("Restore Window Size"),
        &gettext("Keep the size used in the last session"),
        current.restore_window_size,
    );
    let restore_state = switch(
        "preferences-restore-state",
        &gettext("Restore Window State"),
        &gettext("Keep the window maximized or normal as in the last session"),
        current.restore_window_state,
    );
    let restore_page = switch(
        "preferences-restore-page",
        &gettext("Restore Last Page"),
        &gettext("Reopen the last dashboard page instead of Home"),
        current.restore_last_page,
    );
    for row in [&restore_size, &restore_state, &restore_page] {
        window_group.add(row);
    }
    general_page.add(&window_group);
    pages.add_named(&general_page, Some("general"));

    let notifications_page = adw::PreferencesPage::new();
    let notices = current.notifications;
    let notifications_general = adw::PreferencesGroup::builder()
        .title(gettext("General"))
        .build();
    let notifications_enabled = switch(
        "preferences-notifications-enabled",
        &gettext("Enable Notifications"),
        &gettext("Show DriveSync notifications on your desktop"),
        notices.enabled,
    );
    notifications_general.add(&notifications_enabled);
    let notify = switch(
        "preferences-notify",
        &gettext("Running in Background"),
        &gettext("Show a notification when the window is closed"),
        notices.background,
    );
    notifications_general.add(&notify);
    let skip_presented = switch(
        "preferences-notifications-skip-presented",
        &gettext("Avoid Repeated Notifications"),
        &gettext("Skip what the GNOME Shell extension already shows"),
        notices.skip_presented,
    );
    notifications_general.add(&skip_presented);
    notifications_page.add(&notifications_general);
    let notifications_sync = adw::PreferencesGroup::builder()
        .title(gettext("Synchronization"))
        .build();
    let notify_sync_errors = switch(
        "preferences-notify-sync-errors",
        &gettext("Synchronization Errors"),
        &gettext("Notify when errors prevent files or folders from synchronizing"),
        notices.sync_errors,
    );
    notifications_sync.add(&notify_sync_errors);
    let notify_conflicts = switch(
        "preferences-notify-conflicts",
        &gettext("Conflicts"),
        &gettext("Notify when conflicts need your decision"),
        notices.sync_conflicts,
    );
    notifications_sync.add(&notify_conflicts);
    let notify_deletions = switch(
        "preferences-notify-deletions",
        &gettext("Deletion Confirmation"),
        &gettext("Notify when deletions are waiting for your approval"),
        notices.deletion_confirmation,
    );
    notifications_sync.add(&notify_deletions);
    notifications_page.add(&notifications_sync);
    let notifications_files = adw::PreferencesGroup::builder()
        .title(gettext("Files on Demand"))
        .build();
    let notify_download_started = switch(
        "preferences-notify-download-started",
        &gettext("Download Started"),
        &gettext("Notify while a requested file is being downloaded"),
        notices.download_started,
    );
    let notify_download_completed = switch(
        "preferences-notify-download-completed",
        &gettext("Download Completed"),
        &gettext("Notify when the file is available on this computer"),
        notices.download_completed,
    );
    let notify_download_failed = switch(
        "preferences-notify-download-failed",
        &gettext("Download Failed"),
        &gettext("Notify when a requested file could not be downloaded"),
        notices.download_failed,
    );
    let notify_open_failed = switch(
        "preferences-notify-open-failed",
        &gettext("Opening Failed"),
        &gettext("Notify when a requested file could not be opened"),
        notices.open_failed,
    );
    for row in [
        &notify_download_started,
        &notify_download_completed,
        &notify_download_failed,
        &notify_open_failed,
    ] {
        notifications_files.add(row);
    }
    notifications_page.add(&notifications_files);
    let notifications_privacy = adw::PreferencesGroup::builder()
        .title(gettext("Privacy"))
        .description(gettext(
            "When hidden, notifications use generic messages instead.",
        ))
        .build();
    let notify_file_names = switch(
        "preferences-notify-file-names",
        &gettext("Show File Names"),
        &gettext("Allow notifications to include file and folder names"),
        notices.show_file_names,
    );
    let notify_identity = switch(
        "preferences-notify-account-identity",
        &gettext("Show Account Identity"),
        &gettext("Allow notifications to include the account name or email"),
        notices.show_account_identity,
    );
    notifications_privacy.add(&notify_file_names);
    notifications_privacy.add(&notify_identity);
    notifications_page.add(&notifications_privacy);
    // Individual choices stay stored while the master switch is off.
    for row in [
        &skip_presented,
        &notify_sync_errors,
        &notify_conflicts,
        &notify_deletions,
        &notify_download_started,
        &notify_download_completed,
        &notify_download_failed,
        &notify_open_failed,
        &notify_file_names,
        &notify_identity,
    ] {
        notifications_enabled
            .bind_property("active", row, "sensitive")
            .sync_create()
            .build();
    }
    let keep_running = Rc::new(Cell::new(current.keep_running));
    let update_notify = {
        let notify = notify.downgrade();
        let enabled = notifications_enabled.downgrade();
        let keep_running = keep_running.clone();
        move || {
            if let (Some(notify), Some(enabled)) = (notify.upgrade(), enabled.upgrade()) {
                notify.set_sensitive(keep_running.get() && enabled.is_active());
            }
        }
    };
    update_notify();
    notifications_enabled.connect_active_notify({
        let update_notify = update_notify.clone();
        move |_| update_notify()
    });
    pages.add_named(&notifications_page, Some("notifications"));
    pages.add_named(
        &super::performance::build(context, toasts),
        Some("performance"),
    );

    let desktop_page = adw::PreferencesPage::new();
    let desktop = adw::PreferencesGroup::builder()
        .title(gettext("Desktop Integration"))
        .description(gettext("Follow synchronization in GNOME Shell and Nautilus. DriveSync works independently of these optional extensions."))
        .build();
    let share = adw::SwitchRow::builder()
        .title(gettext("Share Synchronization Details"))
        .subtitle(gettext(
            "Share account display names, file names and local folder paths with applications in this session. Required for Nautilus; GNOME Shell can show basic status without it.",
        ))
        .active(current.share_synchronization_details)
        .build();
    share.set_widget_name("preferences-share-sync-details");
    desktop.add(&share);
    let logos = switch(
        "preferences-show-service-logos",
        &gettext("Show Service Logos on Folders"),
        &gettext("Nautilus shows the logo of the service, such as Google Drive or Dropbox, on each synchronized folder"),
        current.show_service_logos,
    );
    share
        .bind_property("active", &logos, "sensitive")
        .sync_create()
        .build();
    desktop.add(&logos);
    let status = switch(
        "preferences-show-folder-status",
        &gettext("Show Synchronization Status on Folders"),
        &gettext("Nautilus shows the status on each synchronized folder. The items inside always show theirs"),
        current.show_folder_status,
    );
    share
        .bind_property("active", &status, "sensitive")
        .sync_create()
        .build();
    desktop.add(&status);
    desktop_page.add(&desktop);
    let extensions = adw::PreferencesGroup::builder()
        .title(gettext("Extensions"))
        .description(gettext("Install extensions separately and enable them in your desktop. Sharing authorization does not confirm installation or activation."))
        .build();
    for (title, subtitle, icon, uri) in [
        (
            "GNOME Shell",
            "Follow synchronization from the top bar.",
            "preferences-desktop-display-symbolic",
            "https://github.com/drivesync-org/gnome-shell",
        ),
        (
            "Nautilus",
            "View synchronization status directly on files and folders.",
            "folder-symbolic",
            "https://github.com/drivesync-org/nautilus",
        ),
    ] {
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(gettext("Installation and activation not verified"))
            .tooltip_text(gettext(subtitle))
            .activatable(true)
            .build();
        if title == "GNOME Shell" {
            super::desktop::observe_shell(&row);
        }
        row.add_prefix(&gtk::Image::from_icon_name(icon));
        row.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        row.connect_activated(move |row| {
            let parent = row.root().and_downcast::<gtk::Window>();
            gtk::UriLauncher::new(uri).launch(parent.as_ref(), gtk::gio::Cancellable::NONE, |_| {});
        });
        extensions.add(&row);
    }
    desktop_page.add(&extensions);
    let show_banner = adw::SwitchRow::builder()
        .title(gettext("Show Extensions Suggestion"))
        .subtitle(gettext(
            "Show a banner about desktop extensions on the home page.",
        ))
        .active(current.show_extensions_banner)
        .build();
    show_banner.set_widget_name("preferences-show-extensions-banner");
    extensions.add(&show_banner);
    pages.add_named(&desktop_page, Some("desktop"));

    pages.add_named(
        &super::configuration::build(context, navigation, toasts, selected_account),
        Some("accounts"),
    );
    pages.add_named(&super::folder_access::build(context), Some("folder-access"));
    let sections = [
        ("general", "General", "preferences-system-symbolic"),
        (
            "notifications",
            "Notifications",
            "preferences-system-notifications-symbolic",
        ),
        (
            "performance",
            "Performance",
            "power-profile-performance-symbolic",
        ),
        ("accounts", "Accounts", "avatar-default-symbolic"),
        ("folder-access", "Folder Access", "folder-symbolic"),
        (
            "desktop",
            "Desktop Integration",
            "application-x-addon-symbolic",
        ),
    ];
    for (_, title, icon) in sections {
        let row = adw::ActionRow::builder().title(gettext(title)).build();
        row.add_prefix(&gtk::Image::from_icon_name(icon));
        list.append(&row);
    }
    let weak_pages = pages.downgrade();
    let weak_content = content.downgrade();
    let weak_split = split.downgrade();
    list.connect_row_selected(move |_, row| {
        if let (Some(row), Some(pages), Some(content)) =
            (row, weak_pages.upgrade(), weak_content.upgrade())
        {
            if let Some((name, title, _)) = sections.get(row.index() as usize) {
                pages.set_visible_child_name(name);
                content.set_title(&gettextrs::gettext(*title));
            }
        }
    });
    list.select_row(
        sections
            .iter()
            .position(|(name, _, _)| *name == selected_section)
            .and_then(|index| list.row_at_index(index as i32))
            .as_ref(),
    );
    if matches!(selected_section, "desktop" | "folder-access") {
        split.set_show_content(true);
    }
    list.connect_row_activated(move |_, _| {
        if let Some(split) = weak_split.upgrade() {
            split.set_show_content(true);
        }
    });
    let weak_list = list.downgrade();
    let weak_no_results = no_results.downgrade();
    let weak_pages = pages.downgrade();
    search.connect_search_changed(move |entry| {
        if let (Some(list), Some(no_results), Some(pages)) = (
            weak_list.upgrade(),
            weak_no_results.upgrade(),
            weak_pages.upgrade(),
        ) {
            let query = entry.text().to_lowercase();
            let query = query.trim();
            let mut first_match = None;
            for (index, (name, title, _)) in sections.iter().enumerate() {
                let mut terms = gettext(*title);
                if let Some(page) = pages.child_by_name(name) {
                    append_search_text(&page, &mut terms);
                }
                let terms = terms.to_lowercase();
                let matches = query.split_whitespace().all(|word| terms.contains(word));
                if let Some(row) = list.row_at_index(index as i32) {
                    row.set_visible(matches);
                    if matches && first_match.is_none() {
                        first_match = Some(row);
                    }
                }
            }
            no_results.set_visible(first_match.is_none());
            pages.set_visible(first_match.is_some());
            if list
                .selected_row()
                .is_none_or(|row| !row.property::<bool>("visible"))
            {
                list.select_row(first_match.as_ref());
            }
        }
    });
    let breakpoint = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        660.0,
        adw::LengthUnit::Sp,
    ));
    breakpoint.add_setter(&split, "collapsed", Some(&true.to_value()));
    let bin = adw::BreakpointBin::new();
    bin.set_width_request(320);
    bin.set_height_request(320);
    bin.set_child(Some(&split));
    bin.add_breakpoint(breakpoint);
    let page = adw::NavigationPage::new(&bin, &gettextrs::gettext("Preferences"));
    page.set_widget_name("drivesync-preferences");

    // Handlers re-read the file so each control changes only its own setting.
    let weak_toasts = toasts.downgrade();
    let report: Rc<dyn Fn(Result<(), gtk::glib::Error>)> = Rc::new(move |result| {
        if let (Err(_), Some(toasts)) = (result, weak_toasts.upgrade()) {
            toasts.add_toast(adw::Toast::new(&gettext("Preferences could not be saved")));
        }
    });
    let save_theme = report.clone();
    let save_share = report.clone();
    let save_banner = report.clone();
    let save_logos = report.clone();
    let logos_context = context.clone();
    let logos_updating = Cell::new(false);
    logos.connect_active_notify(move |row| {
        if logos_updating.get() {
            return;
        }
        let mut value = Preferences::load();
        value.show_service_logos = row.is_active();
        let result = value.save();
        if result.is_err() {
            logos_updating.set(true);
            row.set_active(!row.is_active());
            logos_updating.set(false);
        } else if let Some(engine) = logos_context.engine.borrow().as_ref() {
            engine.show_service_logos(&logos_context.desktop, row.is_active());
        }
        save_logos(result);
    });
    let save_status = report.clone();
    let status_context = context.clone();
    let status_updating = Cell::new(false);
    status.connect_active_notify(move |row| {
        if status_updating.get() {
            return;
        }
        let mut value = Preferences::load();
        value.show_folder_status = row.is_active();
        let result = value.save();
        if result.is_err() {
            status_updating.set(true);
            row.set_active(!row.is_active());
            status_updating.set(false);
        } else if let Some(engine) = status_context.engine.borrow().as_ref() {
            engine.show_folder_status(&status_context.desktop, row.is_active());
        }
        save_status(result);
    });
    let banner_updating = Cell::new(false);
    show_banner.connect_active_notify(move |row| {
        if banner_updating.get() {
            return;
        }
        let mut value = Preferences::load();
        let previous = value.show_extensions_banner;
        value.show_extensions_banner = row.is_active();
        let result = value.save();
        if result.is_err() {
            banner_updating.set(true);
            row.set_active(previous);
            banner_updating.set(false);
        }
        save_banner(result);
    });
    let save_scheme = report.clone();
    theme.connect_selected_notify(move |row| {
        let theme = Theme::ALL
            .get(row.selected() as usize)
            .copied()
            .unwrap_or_default();
        crate::ui::theme::apply(theme);
        let mut value = Preferences::load();
        value.theme = theme;
        save_theme(value.save());
    });
    scheme.connect_selected_notify(move |row| {
        let scheme = ColorScheme::ALL
            .get(row.selected() as usize)
            .copied()
            .unwrap_or_default();
        adw::StyleManager::default().set_color_scheme(super::appearance(scheme));
        let mut value = Preferences::load();
        value.color_scheme = scheme;
        save_scheme(value.save());
    });
    let fields: [(&adw::SwitchRow, Field); 19] = [
        (&activity, |p| &mut p.activity_sidebar_visible),
        (&confirm_quit, |p| &mut p.confirm_quit_while_synchronizing),
        (&restore_size, |p| &mut p.restore_window_size),
        (&restore_state, |p| &mut p.restore_window_state),
        (&restore_page, |p| &mut p.restore_last_page),
        (&notifications_enabled, |p| &mut p.notifications.enabled),
        (&notify, |p| &mut p.notifications.background),
        (&skip_presented, |p| &mut p.notifications.skip_presented),
        (&notify_sync_errors, |p| &mut p.notifications.sync_errors),
        (&notify_conflicts, |p| &mut p.notifications.sync_conflicts),
        (&notify_deletions, |p| {
            &mut p.notifications.deletion_confirmation
        }),
        (&notify_download_started, |p| {
            &mut p.notifications.download_started
        }),
        (&notify_download_completed, |p| {
            &mut p.notifications.download_completed
        }),
        (&notify_download_failed, |p| {
            &mut p.notifications.download_failed
        }),
        (&notify_open_failed, |p| &mut p.notifications.open_failed),
        (&notify_file_names, |p| &mut p.notifications.show_file_names),
        (&notify_identity, |p| {
            &mut p.notifications.show_account_identity
        }),
        (&autostart, |p| &mut p.autostart),
        (&start_hidden, |p| &mut p.start_in_background),
    ];
    for (row, field) in fields {
        let report = report.clone();
        row.connect_active_notify(move |row| {
            let mut value = Preferences::load();
            *field(&mut value) = row.is_active();
            report(value.save());
        });
    }
    // Registered after saving, so the portal request carries the new choice.
    for row in [&autostart, &start_hidden] {
        let toasts = toasts.downgrade();
        row.connect_active_notify(move |_| register_startup(toasts.clone()));
    }
    close_action.connect_selected_notify({
        let report = report.clone();
        move |row| {
            keep_running.set(row.selected() == 0);
            update_notify();
            let mut value = Preferences::load();
            value.keep_running = keep_running.get();
            report(value.save());
        }
    });
    let share_context = context.clone();
    let updating = Rc::new(Cell::new(false));
    share.connect_active_notify(move |row| {
        if updating.get() {
            return;
        }
        if row.is_active() {
            updating.set(true);
            row.set_active(false);
            updating.set(false);
            let dialog = adw::AlertDialog::builder()
                .heading(gettext("Share synchronization details?"))
                .body(gettext("Other applications in your session will be able to access file names, account display names and synchronized folder paths.\n\nTurning this option off prevents further sharing of these details, but does not remove information received previously."))
                .build();
            dialog.add_responses(&[("cancel", &gettext("Cancel")), ("allow", &gettext("Allow"))]);
            dialog.set_response_appearance("allow", adw::ResponseAppearance::Suggested);
            dialog.set_default_response(Some("cancel"));
            dialog.set_close_response("cancel");
            dialog.set_widget_name("share-sync-details-confirmation");
            let weak_row = row.downgrade();
            let updating = updating.clone();
            let context = share_context.clone();
            let report = save_share.clone();
            dialog.connect_response(None, move |_, response| {
                if response != "allow" {
                    return;
                }
                let Some(row) = weak_row.upgrade() else { return };
                let mut value = Preferences::load();
                value.share_synchronization_details = true;
                let result = value.save();
                if result.is_ok() {
                    updating.set(true);
                    row.set_active(true);
                    updating.set(false);
                    if let Some(engine) = context.engine.borrow().as_ref() {
                    engine.share_details(&context.desktop, true);
                }
                }
                report(result);
            });
            dialog.present(Some(row));
        } else {
            let mut value = Preferences::load();
            value.share_synchronization_details = false;
            let result = value.save();
            if result.is_err() {
                updating.set(true);
                row.set_active(true);
                updating.set(false);
            } else {
                if let Some(engine) = share_context.engine.borrow().as_ref() {
                    engine.share_details(&share_context.desktop, false);
                }
            }
            save_share(result);
        }
    });
    page
}

/// Opens the account list and then the requested account, preserving Back navigation.
pub(crate) fn show_account(
    context: &crate::application::Context,
    navigation: &adw::NavigationView,
    toasts: &adw::ToastOverlay,
    account: drivesync_engine::AccountId,
) {
    if navigation.root().is_none() || !navigation.is_sensitive() {
        return;
    }
    navigation.push(&build_with_context(
        context,
        navigation,
        toasts,
        Some(account),
        "accounts",
    ));
}

/// Selects the boolean preference persisted by a switch.
type Field = fn(&mut Preferences) -> &mut bool;

fn switch(name: &str, title: &str, subtitle: &str, active: bool) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder()
        .title(title)
        .subtitle(subtitle)
        .active(active)
        .build();
    row.set_widget_name(name);
    row
}

/// A row that chooses one of `labels`, starting at `selected`.
fn choice(
    name: &str,
    title: &str,
    subtitle: &str,
    labels: &[String],
    selected: Option<usize>,
) -> adw::ComboRow {
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let row = adw::ComboRow::builder()
        .title(title)
        .subtitle(subtitle)
        .model(&gtk::StringList::new(&labels))
        .build();
    row.set_widget_name(name);
    row.set_selected(selected.unwrap_or(0) as u32);
    row
}

/// Applies the stored startup choice through the Background portal. The desktop
/// may refuse it; the choice is kept and retried at the next start.
fn register_startup(toasts: gtk::glib::WeakRef<adw::ToastOverlay>) {
    gtk::glib::spawn_future_local(async move {
        let grant = crate::services::background::request().await;
        let wanted = crate::services::background::Startup::stored().autostart;
        let message = if !grant.background {
            gettext("Background execution is not allowed by your desktop")
        } else if wanted && !grant.autostart {
            gettext("Automatic startup could not be enabled")
        } else {
            return;
        };
        if let Some(toasts) = toasts.upgrade() {
            toasts.add_toast(adw::Toast::new(&message));
        }
    });
}

/// Reads the displayed, translated copy instead of maintaining a second keyword list.
fn append_search_text(widget: &gtk::Widget, text: &mut String) {
    if let Some(row) = widget.downcast_ref::<adw::PreferencesRow>() {
        text.push(' ');
        text.push_str(&row.title());
    }
    if let Some(row) = widget.downcast_ref::<adw::ActionRow>() {
        text.push(' ');
        if let Some(subtitle) = row.subtitle() {
            text.push_str(&subtitle);
        }
    }
    if let Some(group) = widget.downcast_ref::<adw::PreferencesGroup>() {
        text.push(' ');
        text.push_str(&group.title());
        if let Some(description) = group.description() {
            text.push(' ');
            text.push_str(&description);
        }
    }
    let mut child = widget.first_child();
    while let Some(current) = child {
        append_search_text(&current, text);
        child = current.next_sibling();
    }
}
