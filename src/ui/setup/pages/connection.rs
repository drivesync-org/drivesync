//! Browser sign-in presentation, independent of authorization implementation.
use crate::services::setup::RegisteredProvider;
use adw::{gtk, prelude::*};
use gettextrs::gettext;
pub(in crate::ui::setup) struct ConnectionPage {
    root: gtk::Box,
    icon: gtk::Image,
    provider: gtk::Label,
    description: gtk::Label,
    identity: gtk::Label,
    connect: gtk::Button,
    connect_label: gtk::Label,
    sign_in_icon: gtk::Image,
    copy: gtk::Button,
    create: gtk::Button,
    import: gtk::Button,
    guide: crate::ui::components::google_setup_guide::GoogleSetupGuide,
    spinner: adw::Spinner,
    security: gtk::Label,
}
impl ConnectionPage {
    pub(crate) fn new() -> Self {
        let root = super::content();
        root.set_widget_name("setup-connection-page");
        let icon = gtk::Image::builder().pixel_size(112).build();
        let header = super::PageHeader::new("connection", &icon, "", &gettext(
            "Connect your Google account to allow DriveSync to access your files on Google Drive."));
        let provider = header.title().clone();
        let description = header.description().clone();
        root.append(header.widget());
        let identity = gtk::Label::builder()
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .selectable(true)
            .build();
        let spinner = adw::Spinner::new();
        let connect = gtk::Button::builder().halign(gtk::Align::Center).build();
        connect.set_widget_name("setup-connect");
        connect.add_css_class("pill");
        let button_content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        button_content.set_halign(gtk::Align::Center);
        let sign_in_icon = crate::ui::components::svg_icon(
            include_str!("../../../../data/icons/google-sign-in.svg"),
            24,
        );
        let connect_label = gtk::Label::new(Some(&gettext("Sign in with Google")));
        connect_label.set_widget_name("setup-connect-label");
        connect_label.set_wrap(true);
        button_content.append(&sign_in_icon);
        button_content.append(&connect_label);
        connect.set_child(Some(&button_content));
        let copy = gtk::Button::with_label(&gettext("Copy Link"));
        copy.set_widget_name("setup-copy");
        copy.set_halign(gtk::Align::Center);
        copy.add_css_class("flat");
        let security = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        security.set_halign(gtk::Align::Center);
        security.set_margin_top(8);
        let shield = gtk::Image::from_icon_name("security-high-symbolic");
        shield.set_pixel_size(20);
        shield.add_css_class("dim-label");
        security.append(&shield);
        let security_text = gtk::Label::builder()
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .xalign(0.0)
            .max_width_chars(48)
            .css_classes(["caption"])
            .build();
        security.append(&security_text);
        root.append(&identity);
        root.append(&spinner);
        let actions = gtk::Box::new(gtk::Orientation::Vertical, 6);
        actions.set_margin_top(12);
        actions.set_margin_bottom(12);
        let create = gtk::Button::with_label(&gettext("Create personal credentials"));
        create.set_widget_name("setup-create-credentials");
        let import = gtk::Button::with_label(&gettext("Import credentials"));
        import.set_widget_name("setup-import-credentials");
        import.add_css_class("suggested-action");
        let guide = crate::ui::components::google_setup_guide::GoogleSetupGuide::credentials();
        guide.gate(&create);
        guide.gate(&import);
        actions.append(guide.widget());
        actions.append(&create);
        actions.append(&import);
        actions.append(&connect);
        actions.append(&copy);
        root.append(&actions);
        root.append(&security);
        Self {
            create,
            import,
            guide,
            root,
            icon,
            provider,
            description,
            identity,
            connect,
            connect_label,
            sign_in_icon,
            copy,
            spinner,
            security: security_text,
        }
    }
    pub(crate) fn widget(&self) -> &impl IsA<gtk::Widget> {
        &self.root
    }
    pub(crate) fn update(
        &self,
        provider: Option<&RegisteredProvider>,
        identity: Option<&str>,
        busy: bool,
        signing_in: bool,
        has_url: bool,
        mode: (bool, bool, bool),
    ) {
        let (reauthorize, credentials, cancelling) = mode;
        let name = provider.map(|p| p.name.as_str()).unwrap_or("");
        let google = provider.is_none_or(|p| p.personal_credentials);
        let named = |text: String| text.replace("{provider}", name);
        if self.provider.text() != name {
            if let Some(provider) = provider {
                let bytes = gtk::glib::Bytes::from_static(provider.icon_svg.as_bytes());
                self.icon.set_from_gicon(&gtk::gio::BytesIcon::new(&bytes));
            } else {
                self.icon.clear();
            }
            self.provider.set_label(name);
        }
        self.provider.set_label(&if credentials {
            gettext("Create or import credentials")
        } else if google {
            gettext("Authenticate your Google account")
        } else {
            named(gettext("Connect your {provider} account"))
        });
        self.security.set_label(&if google {
            gettext("You will be redirected to Google to authorize access.\nDriveSync does not have access to your Google password. Credentials and tokens are stored on your device.")
        } else {
            named(gettext("You will be redirected to {provider} to authorize access.\nDriveSync does not have access to your password. Tokens are stored on your device."))
        });
        self.description.set_label(&gettext(if credentials {
            "Create a Desktop app in Google Cloud and import its JSON. Already have the file? Import it to continue."
        } else {
            "Sign in in your browser, then return to DriveSync to continue."
        }));
        self.identity.set_label(identity.unwrap_or(""));
        self.identity.set_visible(identity.is_some());
        let needs_authorization = identity.is_none() || reauthorize;
        self.create.set_visible(credentials);
        self.import.set_visible(credentials);
        self.guide.widget().set_visible(credentials);
        self.guide.handle().set_enabled(!busy);
        self.connect
            .set_visible(!credentials && needs_authorization);
        self.connect
            .set_sensitive(!busy || (signing_in && !cancelling));
        let label = if cancelling {
            gettext("Please wait…")
        } else if signing_in {
            gettext("Cancel sign-in")
        } else if reauthorize {
            let text = gettext("Authorize Drive access…");
            provider.map_or_else(
                || text.clone(),
                |p| crate::services::service_name::named(text.clone(), &p.id),
            )
        } else if google {
            gettext("Sign in with Google")
        } else {
            named(gettext("Sign in with {provider}"))
        };
        self.connect_label.set_label(&label);
        self.connect
            .update_property(&[gtk::accessible::Property::Label(&label)]);
        self.sign_in_icon.set_visible(google && !signing_in);
        self.copy
            .set_visible(has_url && (identity.is_none() || reauthorize));
        self.copy.set_sensitive(has_url);
        self.spinner.set_visible(busy);
    }
    pub(crate) fn on_create(&self, callback: impl Fn() + 'static) {
        self.create.connect_clicked(move |_| callback());
    }
    pub(crate) fn on_import(&self, callback: impl Fn() + 'static) {
        self.import.connect_clicked(move |_| callback());
    }
    pub(crate) fn on_connect(&self, callback: impl Fn() + 'static) {
        self.connect.connect_clicked(move |_| callback());
    }
    pub(crate) fn on_copy(&self, callback: impl Fn() + 'static) {
        self.copy.connect_clicked(move |_| callback());
    }
}
