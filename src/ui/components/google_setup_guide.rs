//! Shared, session-only onboarding acknowledgement. Never accepts Google's terms.
use adw::{gtk, prelude::*};
use gettextrs::gettext;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub(crate) struct GoogleSetupGuide {
    root: gtk::Box,
    handle: GuideHandle,
}
#[derive(Clone)]
pub(crate) struct GuideHandle(Rc<State>);
struct State {
    read: gtk::glib::WeakRef<gtk::CheckButton>,
    enabled: Cell<bool>,
    buttons: RefCell<Vec<gtk::glib::WeakRef<gtk::Button>>>,
}
impl GuideHandle {
    pub(crate) fn confirmed(&self) -> bool {
        self.0.read.upgrade().is_some_and(|read| read.is_active())
    }
    pub(crate) fn set_enabled(&self, enabled: bool) {
        self.0.enabled.set(enabled);
        if let Some(read) = self.0.read.upgrade() {
            read.set_sensitive(enabled);
        }
        self.refresh();
    }
    fn refresh(&self) {
        let ready = self.0.enabled.get() && self.confirmed();
        for button in self
            .0
            .buttons
            .borrow()
            .iter()
            .filter_map(|weak| weak.upgrade())
        {
            button.set_sensitive(ready);
        }
    }
}
impl GoogleSetupGuide {
    pub(crate) fn new() -> Self {
        Self::build(false)
    }
    pub(crate) fn credentials() -> Self {
        Self::build(true)
    }
    fn build(credentials_only: bool) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.set_widget_name("google-setup-guide");
        let title = gtk::Label::builder()
            .label(gettext("Before connecting your account"))
            .xalign(0.0)
            .css_classes(["heading"])
            .build();
        root.append(&title);
        for (index, text) in [
            gettext("1. Create personal credentials, choose Desktop app and download the JSON. Return here and import it. If you already have the JSON, import it directly. Each account needs its own credentials."),
            gettext("2. Continue to authenticate your Google account in the browser, then return to DriveSync."),
            gettext("3. Open Google Drive API in the same project, click Enable, then return to DriveSync to verify activation."),
            gettext("4. After activation is verified, choose your remote and local folders."),
        ].into_iter().enumerate() {
            if credentials_only && index > 0 { continue; }
            root.append(&gtk::Label::builder().label(text).wrap(true).xalign(0.0).max_width_chars(65).build());
        }
        let links = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .row_spacing(4)
            .column_spacing(8)
            .build();
        links.insert(&gtk::LinkButton::with_label(
            "https://console.cloud.google.com/auth/overview/personal?clientType=desktop&apis=drive.googleapis.com&projectName=DriveSync&clientName=DriveSync&isAgent=false",
            &gettext("Open personal credential setup")), -1);
        links.insert(
            &gtk::LinkButton::with_label(
                "https://console.cloud.google.com/apis/library/drive.googleapis.com",
                &gettext("Open Google Drive API"),
            ),
            -1,
        );
        links.insert(
            &gtk::LinkButton::with_label(
                crate::core::build_info::CREDENTIALS_GUIDE_URL,
                &gettext("Step-by-step guide"),
            ),
            -1,
        );
        if !credentials_only {
            root.append(&links);
        }
        let read = gtk::CheckButton::with_label(&gettext("I have read the steps"));
        read.set_widget_name("google-setup-guide-read");
        root.append(&read);
        let handle = GuideHandle(Rc::new(State {
            read: read.downgrade(),
            enabled: Cell::new(true),
            buttons: RefCell::default(),
        }));
        let changing = handle.clone();
        read.connect_toggled(move |_| changing.refresh());
        Self { root, handle }
    }
    pub(crate) fn widget(&self) -> &gtk::Box {
        &self.root
    }
    pub(crate) fn handle(&self) -> GuideHandle {
        self.handle.clone()
    }
    pub(crate) fn gate(&self, button: &gtk::Button) {
        self.handle.0.buttons.borrow_mut().push(button.downgrade());
        self.handle.refresh();
    }
}
