//! Read-only setup summary. No storage or verification is performed here.
use adw::{gtk, prelude::*};
use gettextrs::gettext;
pub(in crate::ui::setup) struct Summary {
    root: adw::PreferencesGroup,
    account: adw::ActionRow,
    local: adw::ActionRow,
    remote: adw::ActionRow,
}
impl Summary {
    pub(crate) fn new() -> Self {
        let root = adw::PreferencesGroup::new();
        let account = crate::ui::row(&gettext("Connected account"), "", "avatar-default-symbolic");
        account.set_widget_name("setup-review-account");
        let local = crate::ui::row(&gettext("Local folder"), "", "folder-symbolic");
        root.add(&account);
        root.add(&local);
        let remote = crate::ui::row(&gettext("Remote folder"), "", "folder-remote-symbolic");
        remote.set_widget_name("setup-review-remote");
        root.add(&remote);
        Self {
            root,
            account,
            local,
            remote,
        }
    }
    pub(crate) fn widget(&self) -> &impl IsA<gtk::Widget> {
        &self.root
    }
    pub(crate) fn set_details(&self, provider: &str, account: &str, local: &str, remote: &str) {
        self.account
            .set_subtitle(&format!("{provider} · {account}"));
        self.local.set_subtitle(local);
        self.remote.set_title(&if remote.contains('\n') {
            gettext("Synchronized folders")
        } else {
            gettext("Remote folder")
        });
        self.remote.set_subtitle(remote);
    }
}
