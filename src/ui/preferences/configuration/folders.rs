//! Account preferences with local nicknames and completed folder choices.
use crate::services::configuration::{self, Configuration, Saved, SelectedFolder, Start};
use crate::ui::components::remote_folder_picker::{
    engine_source::EngineFolderSource, RemoteFolderPicker, RemoteFolderPickerConfig,
    RemoteFolderPickerResult,
};
use crate::ui::components::selected_folders::{choose_place, SelectedFolders};
use adw::{gtk, prelude::*};
use drivesync_engine::Account;
use gettextrs::gettext;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub(super) fn editor(
    engine: &crate::client::EngineClient,
    account: &Account,
    value: Configuration,
    toasts: &adw::ToastOverlay,
) -> (adw::PreferencesGroup, Option<SelectedFolders>) {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Synchronization"))
        .description(gettext("Changes are checked before they are saved."))
        .build();
    let current = Rc::new(RefCell::new(value.clone()));
    let saved = Rc::new(RefCell::new(value.clone()));
    let busy = Rc::new(Cell::new(false));
    let local = crate::ui::row(&gettext("Local folder"), "", "folder-symbolic");
    local.set_widget_name("preferences-local-folder");
    let remote = crate::ui::row(&gettext("Remote folder"), "", "folder-remote-symbolic");
    remote.set_widget_name("preferences-remote-folder");
    let choose_local = gtk::Button::with_label(&gettext("Choose…"));
    let choose_remote = gtk::Button::with_label(&gettext("Choose…"));
    for button in [&choose_local, &choose_remote] {
        button.set_valign(gtk::Align::Center);
    }
    local.add_suffix(&choose_local);
    remote.add_suffix(&choose_remote);
    group.add(&remote);
    group.add(&local);
    // Selected folders show their own local folders. The one of the account is only where new
    // ones are suggested, so it stays where it is.
    let list = (!value.folders.is_empty()).then(SelectedFolders::new);
    // The selected folder whose remote folder is chosen again; none when one is added.
    let replaced: Rc<RefCell<Option<String>>> = Rc::default();
    if let Some(list) = &list {
        remote.set_visible(false);
        local.set_visible(false);
        list.widget().set_title(&gettext("Synchronized folders"));
        list.widget().set_description(Some(&gettext(
            "Removing a folder does not delete its files.",
        )));
        list.on_replace({
            let choose = choose_remote.downgrade();
            let replaced = replaced.clone();
            move |id| {
                replaced.replace(Some(id));
                if let Some(choose) = choose.upgrade() {
                    choose.emit_clicked();
                }
            }
        });
        list.on_add({
            let choose = choose_remote.downgrade();
            move || {
                if let Some(choose) = choose.upgrade() {
                    choose.emit_clicked();
                }
            }
        });
    }
    let options =
        crate::ui::components::synchronization_options::SynchronizationOptions::new(&group);
    options.set_provider(Some(account.provider.clone()));
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let cancel = gtk::Button::with_label(&gettext("Cancel"));
    let save = gtk::Button::with_label(&gettext("Save"));
    save.set_widget_name("preferences-save-configuration");
    save.add_css_class("suggested-action");
    let spinner = adw::Spinner::new();
    spinner.set_visible(false);
    spinner.set_valign(gtk::Align::Center);
    actions.append(&spinner);
    actions.append(&cancel);
    actions.append(&save);
    group.set_header_suffix(Some(&actions));
    let feedback = adw::Banner::new("");
    feedback.set_use_markup(false);
    group.add(&feedback);
    let render: Rc<dyn Fn()> = {
        let group = group.downgrade();
        let local = local.downgrade();
        let remote = remote.downgrade();
        let save = save.downgrade();
        let cancel = cancel.downgrade();
        let spinner = spinner.downgrade();
        let current = current.clone();
        let saved = saved.clone();
        let busy = busy.clone();
        let update_options = options.updater();
        let list = list.clone();
        Rc::new(move || {
            if let Some(group) = group.upgrade() {
                group.set_sensitive(!busy.get());
            }
            if let Some(spinner) = spinner.upgrade() {
                spinner.set_visible(busy.get());
            }
            let value = current.borrow();
            if let Some(local) = local.upgrade() {
                local.set_subtitle(&value.local_display_path);
            }
            if let Some(remote) = remote.upgrade() {
                remote.set_subtitle(&value.remote_path);
            }
            if let Some(list) = &list {
                list.update(&value.folders, &value.local_display_path, !busy.get(), true);
            }
            update_options(value.on_demand, value.preferences);
            let changed = *value != *saved.borrow();
            if let Some(save) = save.upgrade() {
                save.set_visible(changed);
            }
            if let Some(cancel) = cancel.upgrade() {
                cancel.set_visible(changed);
            }
        })
    };
    render();
    if let Some(list) = &list {
        list.on_remove({
            let current = current.clone();
            let render = render.clone();
            move |id| {
                current
                    .borrow_mut()
                    .folders
                    .retain(|folder| folder.id != id);
                render();
            }
        });
    }
    // Asks for the local folder of one of the selected folders.
    let place: Rc<dyn Fn(String)> = Rc::new({
        let group = group.downgrade();
        let current = current.clone();
        let busy = busy.clone();
        let render = render.clone();
        let feedback = feedback.downgrade();
        move |id| {
            let Some(parent) = group
                .upgrade()
                .and_then(|g| g.root())
                .and_downcast::<gtk::Window>()
            else {
                return;
            };
            let (folder, local) = {
                let current = current.borrow();
                let Some(folder) = current.folders.iter().find(|folder| folder.id == id) else {
                    return;
                };
                (folder.clone(), current.local_uri.clone())
            };
            if busy.replace(true) {
                return;
            }
            render();
            let group = group.clone();
            let current = current.clone();
            let busy = busy.clone();
            let render = render.clone();
            let feedback = feedback.clone();
            gtk::glib::spawn_future_local(async move {
                let chosen = choose_place(&parent, &folder, &local).await;
                busy.set(false);
                if !group.upgrade().is_some_and(|g| g.is_mapped()) {
                    return;
                }
                if let Ok(Some(place)) = &chosen {
                    let mut current = current.borrow_mut();
                    let mut folders = current.folders.iter_mut();
                    if let Some(folder) = folders.find(|folder| folder.id == id) {
                        folder.keep_in(place.clone());
                    }
                }
                if let Some(banner) = feedback.upgrade() {
                    let problem = chosen.err();
                    banner.set_title(problem.as_deref().unwrap_or_default());
                    banner.set_revealed(problem.is_some());
                }
                render();
            });
        }
    });
    if let Some(list) = &list {
        let place = place.clone();
        list.on_place(move |id| place(id));
    }
    options.on_changed({
        let current = current.clone();
        let render = render.clone();
        move |on_demand, preferences| {
            {
                let mut current = current.borrow_mut();
                current.on_demand = on_demand;
                current.preferences = preferences;
            }
            render();
        }
    });
    cancel.connect_clicked({
        let current = current.clone();
        let saved = saved.clone();
        let render = render.clone();
        let feedback = feedback.downgrade();
        move |_| {
            *current.borrow_mut() = saved.borrow().clone();
            if let Some(label) = feedback.upgrade() {
                label.set_revealed(false);
            }
            render();
        }
    });
    save.connect_clicked({
        let engine = engine.clone();
        let current = current.clone();
        let saved = saved.clone();
        let busy = busy.clone();
        let render = render.clone();
        let feedback = feedback.downgrade();
        let toasts = toasts.downgrade();
        let choose_local = choose_local.downgrade();
        let group = group.downgrade();
        let place = place.clone();
        move |_| {
            if busy.replace(true) {
                return;
            }
            if let Some(banner) = feedback.upgrade() {
                banner.set_revealed(false);
            }
            let value = current.borrow().clone();
            render();
            let engine = engine.clone();
            let current = current.clone();
            let saved = saved.clone();
            let busy = busy.clone();
            let render = render.clone();
            let feedback = feedback.clone();
            let toasts = toasts.clone();
            let choose_local = choose_local.clone();
            let group = group.clone();
            let place = place.clone();
            gtk::glib::spawn_future_local(async move {
                for left in configuration::leftovers(&engine, &value).await {
                    use crate::ui::components::confirmation::{mixed_folders, MixedFolders};
                    let answer = match group.upgrade().filter(|group| group.is_mapped()) {
                        Some(parent) => mixed_folders(&parent, &left.path, left.items).await,
                        None => MixedFolders::Cancel,
                    };
                    if answer != MixedFolders::UseAnyway {
                        busy.set(false);
                        render();
                        if answer == MixedFolders::ChooseAnother {
                            match left.folder {
                                Some(folder) => place(folder),
                                None => {
                                    if let Some(choose) = choose_local.upgrade() {
                                        choose.emit_clicked();
                                    }
                                }
                            }
                        }
                        return;
                    }
                }
                let result = configuration::save_checked(&engine, value).await;
                busy.set(false);
                match result {
                    Ok(Saved {
                        configuration: value,
                        start,
                    }) => {
                        *saved.borrow_mut() = value.clone();
                        *current.borrow_mut() = value;
                        let problem = match start {
                            Start::Started => None,
                            Start::Retrying => Some(configuration::retrying_message()),
                            Start::Blocked(cause) => Some(configuration::blocked_message(&cause)),
                        };
                        if let Some(banner) = feedback.upgrade() {
                            banner.set_title(problem.as_deref().unwrap_or_default());
                            banner.set_revealed(problem.is_some());
                        }
                        if let Some(toasts) = toasts.upgrade().filter(|_| problem.is_none()) {
                            toasts.add_toast(adw::Toast::new(&gettext("Configuration saved.")));
                        }
                    }
                    Err(message) => {
                        if let Some(banner) = feedback.upgrade() {
                            banner.set_title(&message);
                            banner.set_revealed(true);
                        }
                    }
                }
                render();
            });
        }
    });
    choose_local.connect_clicked({
        let group = group.downgrade();
        let current = current.clone();
        let busy = busy.clone();
        let render = render.clone();
        move |_| {
            let Some(parent) = group
                .upgrade()
                .and_then(|g| g.root())
                .and_downcast::<gtk::Window>()
            else {
                return;
            };
            if busy.replace(true) {
                return;
            }
            render();
            let group = group.clone();
            let current = current.clone();
            let busy = busy.clone();
            let render = render.clone();
            gtk::glib::spawn_future_local(async move {
                let dialog = gtk::FileDialog::builder()
                    .title(gettext("Choose a local folder"))
                    .modal(true)
                    .build();
                let result = dialog.select_folder_future(Some(&parent)).await;
                busy.set(false);
                if group.upgrade().is_some_and(|g| g.is_mapped()) {
                    if let Ok(file) = result {
                        let mut current = current.borrow_mut();
                        current.local_uri = file.uri().into();
                        current.local_display_path =
                            crate::services::setup::display_path(&current.local_uri);
                    }
                    render();
                }
            });
        }
    });
    let picker: Rc<RefCell<Option<RemoteFolderPicker>>> = Rc::default();
    group.connect_unmap({
        let picker = picker.clone();
        move |_| {
            let pending = picker.borrow_mut().take();
            if let Some(p) = pending {
                p.cancel();
            }
        }
    });
    choose_remote.connect_clicked({
        let group = group.downgrade();
        let engine = engine.clone();
        let current = current.clone();
        let busy = busy.clone();
        let render = render.clone();
        let feedback = feedback.downgrade();
        let picker = picker.clone();
        let account = account.clone();
        move |_| {
            let replaced = replaced.take();
            let Some(parent) = group
                .upgrade()
                .and_then(|g| g.root())
                .and_downcast::<gtk::Window>()
            else {
                return;
            };
            if busy.replace(true) {
                return;
            }
            if let Some(banner) = feedback.upgrade() {
                banner.set_revealed(false);
            }
            render();
            let group = group.clone();
            let engine = engine.clone();
            let current = current.clone();
            let busy = busy.clone();
            let render = render.clone();
            let feedback = feedback.clone();
            let picker = picker.clone();
            let account = account.clone();
            gtk::glib::spawn_future_local(async move {
                let result = EngineFolderSource::open(engine, account.id.clone()).await;
                if !group.upgrade().is_some_and(|g| g.is_mapped()) {
                    busy.set(false);
                    return;
                }
                match result {
                    Ok((root, source)) => {
                        let provider = crate::services::setup::list_providers()
                            .into_iter()
                            .find(|p| p.id == account.provider);
                        let Some(provider) = provider else {
                            busy.set(false);
                            render();
                            return;
                        };
                        let dialog = RemoteFolderPicker::new(
                            RemoteFolderPickerConfig {
                                provider_name: provider.name,
                                provider_icon_svg: provider.icon_svg.into(),
                                account_label: account.email.unwrap_or_default(),
                                root,
                            },
                            source,
                        );
                        let holder = Rc::downgrade(&picker);
                        dialog.connect_response(move |result| {
                            if let RemoteFolderPickerResult::Selected(location) = result {
                                let path = location
                                    .path
                                    .iter()
                                    .map(|f| f.name.as_str())
                                    .collect::<Vec<_>>()
                                    .join(" / ");
                                let id = location.folder.id.0;
                                let mut value = current.borrow_mut();
                                if value.folders.is_empty() {
                                    value.remote_id = id;
                                    value.remote_path = path;
                                } else {
                                    SelectedFolder::choose(
                                        &mut value.folders,
                                        replaced.as_deref(),
                                        id,
                                        path,
                                    );
                                }
                            }
                            busy.set(false);
                            render();
                            if let Some(holder) = holder.upgrade() {
                                holder.borrow_mut().take();
                            }
                        });
                        dialog.present(&parent);
                        *picker.borrow_mut() = Some(dialog);
                    }
                    Err(e) => {
                        let mut message = crate::services::service_name::account_error(&e, Some(&account.provider));
                        if e.kind == drivesync_engine::EngineErrorKind::RemoteFolder(drivesync_engine::RemoteFolderErrorKind::ApiDisabled) {
                            if let Some(url) = e.recovery_url.as_deref() {
                                let opened = crate::services::accounts::open_drive_api_activation(url.as_str()).await;
                                message = if opened.is_ok() {
                                    gettext("Google Drive API is disabled. Its activation page was opened in your browser. Click Enable, wait a few minutes, then choose the remote folder again.")
                                } else {
                                    format!("{}\n{}", gettext("Could not open the activation page. Open this link in your browser, enable Google Drive API, then choose the remote folder again:"), url.as_str())
                                };
                            }
                        }
                        busy.set(false);
                        if let Some(label) = feedback.upgrade() {
                            label.set_title(&message);
                            label.set_revealed(true);
                        }
                        render();
                    }
                }
            });
        }
    });
    (group, list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an isolated GTK display and data directory"]
    fn an_account_with_selected_folders_edits_its_list() {
        if let Ok(directory) = std::env::var("DRIVESYNC_UI_LOCALE_DIR") {
            crate::core::i18n::init();
            gettextrs::bindtextdomain("drivesync", directory).unwrap();
        }
        adw::init().unwrap();
        let directory = gtk::glib::user_data_dir().join("selected-folders-editor");
        let engine = gtk::glib::MainContext::default()
            .block_on(drivesync_engine::Engine::open(
                drivesync_engine::EngineConfig {
                    data_directory: directory,
                    application_id: "com.rtosta.DriveSync.EditorFixture".into(),
                    google_oauth_file: None,
                },
            ))
            .unwrap();
        let account = Account {
            id: drivesync_engine::AccountId("editor".into()),
            provider: drivesync_engine::ProviderId("google".into()),
            provider_user_id: "editor".into(),
            email: None,
            display_name: None,
            state: drivesync_engine::AccountState::Connected,
            created_at: drivesync_engine::Timestamp { unix_millis: 0 },
            updated_at: drivesync_engine::Timestamp { unix_millis: 0 },
        };
        let mut value = Configuration {
            remote_id: String::new(),
            remote_path: String::new(),
            on_demand: false,
            preferences: Default::default(),
            account_id: account.id.clone(),
            local_uri: "file:///home/alex/DriveSync/Personal".into(),
            local_display_path: "/home/alex/DriveSync/Personal".into(),
            folders: Vec::new(),
        };
        for path in ["My Drive / Photos", "My Drive / Projects"] {
            let folder = SelectedFolder::new(path.into(), path.into(), &value.folders);
            value.folders.push(folder);
        }
        let toasts = adw::ToastOverlay::new();
        let engine = crate::client::EngineClient::in_process(engine);
        let (options, folders) = editor(&engine, &account, value, &toasts);
        let folders = folders.unwrap();
        let page = adw::PreferencesPage::new();
        page.add(folders.widget());
        page.add(&options);
        toasts.set_child(Some(&page));
        let window = adw::Window::builder()
            .content(&toasts)
            .default_width(680)
            .default_height(820)
            .build();
        window.present();
        crate::ui::setup::tests::capture_setup_page(&window, "preferences-selected-folders");
        window.close();
    }
}
