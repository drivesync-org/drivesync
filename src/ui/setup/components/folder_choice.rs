//! Folder presentation; picker behavior is supplied as an event by its owner.
use adw::{gtk, prelude::*};
use gettextrs::gettext;
pub(in crate::ui::setup) struct FolderChoice {
    root: adw::PreferencesGroup,
    location: adw::ActionRow,
    choose: gtk::Button,
}
impl FolderChoice {
    pub(crate) fn new() -> Self {
        let root = adw::PreferencesGroup::builder()
            .title(gettext("Local folder"))
            .build();
        let location = adw::ActionRow::builder()
            .title(gettext("On this computer"))
            .subtitle(gettext("Choose a folder"))
            .use_markup(false)
            .subtitle_selectable(true)
            .build();
        location.add_prefix(&gtk::Image::from_icon_name("folder-symbolic"));
        let choose = gtk::Button::builder()
            .label(gettext("Choose…"))
            .valign(gtk::Align::Center)
            .build();
        choose.set_widget_name("setup-choose-local");
        location.add_suffix(&choose);
        location.set_activatable_widget(Some(&choose));
        root.add(&location);
        Self {
            root,
            location,
            choose,
        }
    }
    pub(crate) fn widget(&self) -> &impl IsA<gtk::Widget> {
        &self.root
    }
    pub(crate) fn set_location(&self, path: Option<&str>, enabled: bool) {
        self.location
            .set_subtitle(path.unwrap_or(&gettext("Choose a folder")));
        self.choose.set_sensitive(enabled);
    }
    /// Explains the Document Portal limitation before and after a folder is chosen.
    pub(crate) fn set_direct_access(&self, direct: Option<bool>) {
        let description = match direct {
            None => gettext("Folders inside ~/DriveSync are recommended: changes there are detected as soon as they happen."),
            Some(true) => gettext("DriveSync reads this folder directly and detects changes as soon as they happen."),
            Some(false) => gettext("This folder is outside ~/DriveSync, so DriveSync reaches it through the desktop file portal. Changes made by other apps are found by periodic checks, which can take up to 30 seconds, and synchronization stops if the folder permission is revoked."),
        };
        self.root.set_description(Some(&description));
    }
    /// Whether the folder can no longer be changed.
    pub(crate) fn set_fixed(&self, fixed: bool) {
        self.choose.set_visible(!fixed);
        self.location.set_activatable(!fixed);
    }
    pub(crate) fn on_choose(&self, callback: impl Fn() + 'static) {
        self.choose.connect_clicked(move |_| callback());
    }
}
