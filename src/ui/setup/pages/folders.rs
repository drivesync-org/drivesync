//! Folder choices remain drafts until supported by engine configuration APIs.
use super::super::components::FolderChoice;
use crate::{
    services::configuration::SelectedFolder, ui::components::selected_folders::SelectedFolders,
};
use adw::{gtk, prelude::*};
use gettextrs::gettext;
use std::{cell::Cell, rc::Rc};
pub(in crate::ui::setup) struct FolderSelectionPage {
    root: gtk::Box,
    nickname: adw::EntryRow,
    account: adw::PreferencesGroup,
    note: gtk::Label,
    updating_nickname: Rc<Cell<bool>>,
    local: FolderChoice,
    remote: adw::ActionRow,
    choose_remote: gtk::Button,
    remote_group: adw::PreferencesGroup,
    selected: SelectedFolders,
    selected_note: gtk::Label,
}
impl FolderSelectionPage {
    pub(crate) fn new() -> Self {
        let root = super::content();
        root.set_widget_name("setup-folders-page");
        let icon = crate::ui::components::application_icon(112);
        let header = super::PageHeader::new(
            "folders",
            &icon,
            &gettext("Choose folders"),
            &gettext("Choose where your files will be stored on this computer."),
        );
        root.append(header.widget());
        let account = adw::PreferencesGroup::new();
        let nickname = adw::EntryRow::builder()
            .title(gettext("Account nickname (optional)"))
            .build();
        nickname.set_widget_name("setup-account-nickname");
        account.add(&nickname);
        root.append(&account);
        let remote = adw::PreferencesGroup::builder()
            .title(gettext("Remote folder"))
            .build();
        let remote_location = crate::ui::row(
            &gettext("Remote folder"),
            &gettext("Choose a folder"),
            "folder-remote-symbolic",
        );
        remote_location.set_widget_name("setup-remote-folder");
        let choose_remote = gtk::Button::builder()
            .label(gettext("Choose…"))
            .valign(gtk::Align::Center)
            .build();
        choose_remote.set_widget_name("setup-choose-remote");
        remote_location.add_suffix(&choose_remote);
        remote_location.set_activatable_widget(Some(&choose_remote));
        remote.add(&remote_location);
        remote.set_description(Some(&gettext(
            "Choose a folder from your connected account.",
        )));
        root.append(&remote);
        let selected = SelectedFolders::new();
        selected.widget().set_visible(false);
        root.append(selected.widget());
        let local = FolderChoice::new();
        root.append(local.widget());
        let selected_note = gtk::Label::builder()
            .label(gettext(
                "Each folder is kept in a folder with the same name inside the local folder, unless you choose another place for it. Files that are already there are synchronized too.",
            ))
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .css_classes(["dim-label"])
            .visible(false)
            .build();
        root.append(&selected_note);
        let note = gtk::Label::builder()
            .label(gettext(
                "Your choices are saved when you finish setup. You can go back to change them.",
            ))
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .css_classes(["dim-label"])
            .build();
        root.append(&note);
        Self {
            root,
            nickname,
            account,
            note,
            updating_nickname: Rc::new(Cell::new(false)),
            local,
            remote: remote_location,
            choose_remote,
            remote_group: remote,
            selected,
            selected_note,
        }
    }
    pub(crate) fn widget(&self) -> &impl IsA<gtk::Widget> {
        &self.root
    }
    pub(crate) fn set_provider(&self, provider: Option<drivesync_engine::ProviderId>) {
        let text = gettext("Used only in DriveSync. Your Google profile will not change.");
        self.nickname.set_tooltip_text(Some(&match provider {
            Some(provider) => crate::services::service_name::named(text, &provider),
            None => text,
        }));
    }
    pub(crate) fn set_folders_only(&self, folders_only: bool) {
        self.account.set_visible(!folders_only);
        self.note.set_visible(!folders_only);
    }
    pub(crate) fn update(
        &self,
        path: Option<&str>,
        remote: Option<&str>,
        nickname: &str,
        enabled: bool,
    ) {
        self.updating_nickname.set(true);
        if self.nickname.text() != nickname {
            self.nickname.set_text(nickname);
        }
        self.updating_nickname.set(false);
        self.nickname.set_sensitive(enabled);
        self.local.set_location(path, enabled);
        self.remote
            .set_subtitle(remote.unwrap_or(&gettext("Choose a folder")));
        self.choose_remote.set_sensitive(enabled);
    }
    pub(crate) fn set_direct_access(&self, direct: Option<bool>) {
        self.local.set_direct_access(direct);
    }
    pub(crate) fn on_nickname(&self, callback: impl Fn(String) + 'static) {
        let updating = self.updating_nickname.clone();
        self.nickname.connect_changed(move |row| {
            if !updating.get() {
                callback(row.text().into());
            }
        });
    }
    /// Shows the folders selected one by one, or the single remote folder without them. An
    /// account that already synchronizes keeps its local folder and at least one selected one.
    pub(crate) fn set_selected(
        &self,
        folders: Option<&[SelectedFolder]>,
        local: Option<&str>,
        enabled: bool,
        synchronizing: bool,
    ) {
        self.remote_group.set_visible(folders.is_none());
        self.selected.widget().set_visible(folders.is_some());
        self.selected_note.set_visible(folders.is_some());
        self.local.set_fixed(folders.is_some() && synchronizing);
        if let Some(folders) = folders {
            self.selected
                .update(folders, local.unwrap_or_default(), enabled, synchronizing);
        }
    }
    pub(crate) fn on_remove(&self, callback: impl Fn(String) + 'static) {
        self.selected.on_remove(callback);
    }
    pub(crate) fn on_place(&self, callback: impl Fn(String) + 'static) {
        self.selected.on_place(callback);
    }
    pub(crate) fn on_choose_remote(&self, callback: impl Fn() + Clone + 'static) {
        self.selected.on_add(callback.clone());
        self.choose_remote.connect_clicked(move |_| callback());
    }
    pub(crate) fn on_choose(&self, callback: impl Fn() + 'static) {
        self.local.on_choose(callback);
    }
}
