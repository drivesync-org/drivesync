//! Guides the external activation task and presents verification feedback in context.
use adw::{gtk, prelude::*};
use gettextrs::gettext;

pub(in crate::ui::setup) struct ActivationPage {
    root: gtk::Box,
    open: gtk::Button,
    status: gtk::Box,
    feedback: gtk::Label,
    spinner: gtk::Spinner,
}
impl ActivationPage {
    pub(crate) fn new() -> Self {
        let root = super::content();
        root.set_widget_name("setup-activation-page");
        root.set_spacing(20);
        root.set_valign(gtk::Align::Center);
        let icon = crate::ui::components::application_icon(80);
        let header = super::PageHeader::new(
            "activation",
            &icon,
            &gettext("Enable Google Drive API"),
            &gettext("Your account is connected. Allow this project to access Google Drive before choosing your folders."),
        );
        root.append(header.widget());

        let steps = adw::PreferencesGroup::new();
        let open = gtk::Button::builder()
            .valign(gtk::Align::Center)
            .tooltip_text(gettext("Open the activation page in your browser"))
            .build();
        open.set_widget_name("setup-activate-api");
        let button = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        button.append(&gtk::Label::new(Some(&gettext("Open Google Cloud"))));
        button.append(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        open.set_child(Some(&button));
        open.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Open Google Cloud",
        ))]);
        for (index, (title, description)) in [
            (gettext("Open your credentials' project"), gettext("Use the same Google Cloud project as the JSON file you imported.")),
            (gettext("Click Enable"), gettext("On the Google Drive API page, click Enable. If it is already enabled, leave it as it is.")),
            (gettext("Return here to verify"), gettext("Come back to DriveSync and click I've enabled it — verify. We will check access before continuing.")),
        ].into_iter().enumerate() {
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle(description)
                .use_markup(false)
                .build();
            let number = gtk::Label::new(Some(&(index + 1).to_string()));
            number.set_valign(gtk::Align::Center);
            number.add_css_class("setup-activation-step");
            row.add_prefix(&number);
            if index == 0 {
                row.add_suffix(&open);
                row.set_activatable_widget(Some(&open));
            }
            steps.add(&row);
        }
        root.append(&steps);
        let hint = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        hint.set_halign(gtk::Align::Center);
        hint.append(&gtk::Image::from_icon_name("dialog-information-symbolic"));
        hint.append(
            &gtk::Label::builder()
                .label(gettext(
                    "Activation can take a few minutes. If verification fails, wait and try again.",
                ))
                .wrap(true)
                .xalign(0.0)
                .max_width_chars(58)
                .build(),
        );
        hint.add_css_class("dim-label");
        root.append(&hint);

        let status = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        status.set_widget_name("setup-activation-status");
        status.add_css_class("setup-activation-status");
        let spinner = gtk::Spinner::new();
        status.append(&spinner);
        let feedback = gtk::Label::builder()
            .wrap(true)
            .selectable(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .xalign(0.0)
            .hexpand(true)
            .build();
        feedback.set_widget_name("setup-activation-feedback");
        status.append(&feedback);
        root.append(&status);
        Self {
            root,
            open,
            status,
            feedback,
            spinner,
        }
    }
    pub(crate) fn widget(&self) -> &gtk::Box {
        &self.root
    }
    pub(crate) fn on_open(&self, callback: impl Fn() + 'static) {
        self.open.connect_clicked(move |_| callback());
    }
    pub(crate) fn update(&self, busy: bool, feedback: &str) {
        self.open.set_sensitive(!busy);
        self.spinner.set_spinning(busy);
        self.spinner.set_visible(busy);
        self.feedback.set_label(feedback);
        self.status.set_visible(!feedback.is_empty());
    }
}
