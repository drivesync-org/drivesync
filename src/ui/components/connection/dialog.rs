//! Compact native connection presentation independent of authentication.
use adw::{gtk, prelude::*};
use gettextrs::gettext;
use std::{cell::RefCell, rc::Rc};

/// Controls owned by one browser authorization window.
pub(super) struct ConnectionView {
    window: adw::Window,
    connect: gtk::Button,
    personal: gtk::Box,
    guide: crate::ui::components::google_setup_guide::GoogleSetupGuide,
    create: gtk::Button,
    import: gtk::Button,
    copy: gtk::Button,
    title: gtk::Label,
    subtitle: gtk::Label,
    spinner: adw::Spinner,
    feedback: gtk::Label,
    browser_only: Rc<RefCell<Option<String>>>,
}

impl ConnectionView {
    pub(super) fn window(&self) -> &adw::Window {
        &self.window
    }
    pub(super) fn on_create(&self, callback: impl Fn() + 'static) {
        self.create.connect_clicked(move |_| callback());
    }
    pub(super) fn on_import(&self, callback: impl Fn(std::path::PathBuf) + 'static) {
        let parent = self.window.downgrade();
        let callback = std::rc::Rc::new(callback);
        self.import.connect_clicked(move |_| {
            let Some(parent) = parent.upgrade() else {
                return;
            };
            let picker = gtk::FileDialog::builder()
                .title(gettext("Import personal Google credentials"))
                .modal(true)
                .build();
            let filter = gtk::FileFilter::new();
            filter.set_name(Some(&gettext("JSON credentials")));
            filter.add_pattern("*.json");
            let filters = gtk::gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            picker.set_filters(Some(&filters));
            let callback = callback.clone();
            gtk::glib::spawn_future_local(async move {
                if let Ok(file) = picker.open_future(Some(&parent)).await {
                    if let Some(path) = file.path() {
                        callback(path);
                    }
                }
            });
        });
    }
    pub(super) fn on_connect(&self, callback: impl Fn() + 'static) {
        self.connect.connect_clicked(move |_| callback());
    }
    pub(super) fn on_copy(&self, callback: impl Fn() + 'static) {
        self.copy.connect_clicked(move |_| callback());
    }
    pub(super) fn on_close(&self, callback: impl Fn() + 'static) {
        self.window.connect_close_request(move |_| {
            callback();
            gtk::glib::Propagation::Proceed
        });
    }
    pub(super) fn handle(&self) -> ConnectionHandle {
        ConnectionHandle {
            window: self.window.downgrade(),
            connect: self.connect.downgrade(),
            personal: self.personal.downgrade(),
            guide: self.guide.handle(),
            copy: self.copy.downgrade(),
            title: self.title.downgrade(),
            subtitle: self.subtitle.downgrade(),
            spinner: self.spinner.downgrade(),
            feedback: self.feedback.downgrade(),
            browser_only: self.browser_only.clone(),
        }
    }
    /// Changes presentation only; the controller owns authorization/cancellation.
    pub(super) fn set_waiting(&self, waiting: bool) {
        self.handle().set_waiting(waiting);
    }
}

/// Semantic presentation handle. Redesigns keep this contract and change only
/// this module; controllers neither know nor retain the component's widgets.
#[derive(Clone)]
pub(super) struct ConnectionHandle {
    window: gtk::glib::WeakRef<adw::Window>,
    connect: gtk::glib::WeakRef<gtk::Button>,
    personal: gtk::glib::WeakRef<gtk::Box>,
    guide: crate::ui::components::google_setup_guide::GuideHandle,
    copy: gtk::glib::WeakRef<gtk::Button>,
    title: gtk::glib::WeakRef<gtk::Label>,
    subtitle: gtk::glib::WeakRef<gtk::Label>,
    spinner: gtk::glib::WeakRef<adw::Spinner>,
    feedback: gtk::glib::WeakRef<gtk::Label>,
    /// Name of a provider that needs no personal credentials.
    browser_only: Rc<RefCell<Option<String>>>,
}
impl ConnectionHandle {
    /// Presents a provider whose accounts only sign in through the browser.
    pub(crate) fn set_browser_only(&self, provider: &str) {
        self.browser_only.replace(Some(provider.to_owned()));
        if let Some(personal) = self.personal.upgrade() {
            personal.set_visible(false);
        }
        if let Some(title) = self.title.upgrade() {
            title.set_label(provider);
        }
        if let Some(window) = self.window.upgrade() {
            window.set_title(Some(provider));
        }
        self.set_waiting(false);
    }
    pub(crate) fn set_waiting(&self, waiting: bool) {
        if let Some(personal) = self.personal.upgrade() {
            personal.set_sensitive(!waiting);
        }
        if let (Some(connect), Some(subtitle), Some(spinner), Some(feedback)) = (
            self.connect.upgrade(),
            self.subtitle.upgrade(),
            self.spinner.upgrade(),
            self.feedback.upgrade(),
        ) {
            let provider = self.browser_only.borrow();
            set_waiting(
                &connect,
                &subtitle,
                &spinner,
                &feedback,
                provider.as_deref(),
                waiting,
            );
            self.guide.set_enabled(!waiting);
            // The guide holds the button back until its steps were read.
            if waiting || provider.is_some() {
                connect.set_sensitive(true);
            }
        }
    }
    pub(crate) fn set_connect_enabled(&self, enabled: bool) {
        if let Some(button) = self.connect.upgrade() {
            button.set_sensitive(enabled);
        }
    }
    pub(crate) fn set_copy_enabled(&self, enabled: bool) {
        if let Some(button) = self.copy.upgrade() {
            button.set_sensitive(enabled);
        }
    }
    pub(crate) fn show_feedback(&self, text: &str) {
        if let Some(label) = self.feedback.upgrade() {
            label.set_label(text);
            label.set_visible(true);
        }
    }
    pub(crate) fn copy_url(&self, url: &str) {
        if let Some(window) = self.window.upgrade() {
            window.clipboard().set_text(url);
        }
    }
    pub(crate) fn close(&self) {
        if let Some(window) = self.window.upgrade() {
            window.close();
        }
    }
}

/// Updates shared labels and progress without retaining the dialog window.
fn set_waiting(
    connect: &gtk::Button,
    subtitle: &gtk::Label,
    spinner: &adw::Spinner,
    feedback: &gtk::Label,
    provider: Option<&str>,
    waiting: bool,
) {
    connect.set_label(&if waiting {
        gettext("Cancel")
    } else {
        gettext("Sign In…")
    });
    connect.set_sensitive(true);
    subtitle.set_label(&if waiting {
        gettext("Complete authorization in your web browser, then return here.")
    } else if let Some(provider) = provider {
        gettext("Sign in to {provider} using your web browser.").replace("{provider}", provider)
    } else {
        gettext("Sign in to Google using your web browser.")
    });
    spinner.set_visible(waiting);
    feedback.set_visible(false);
}

/// Fits the normal content naturally; scrolling remains for small displays.
pub(super) fn build(parent: Option<&gtk::Window>) -> ConnectionView {
    let window = adw::Window::builder()
        .title(gettext("Google Account"))
        .modal(true)
        .default_width(420)
        .width_request(300)
        .height_request(300)
        .build();
    window.set_widget_name("google-account-connection");
    window.set_transient_for(parent);
    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&gtk::Label::new(None)));
    toolbar.add_top_bar(&header);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 16);
    for (setter, value) in [
        ("margin-top", 12),
        ("margin-bottom", 24),
        ("margin-start", 24),
        ("margin-end", 24),
    ] {
        content.set_property(setter, value);
    }
    let image = gtk::Image::from_icon_name("network-workgroup-symbolic");
    image.set_pixel_size(80);
    image.add_css_class("dim-label");
    image.set_margin_bottom(8);
    content.append(&image);
    let title = gtk::Label::builder()
        .label(gettext("Google Account"))
        .css_classes(["title-1"])
        .wrap(true)
        .justify(gtk::Justification::Center)
        .build();
    content.append(&title);
    let subtitle = gtk::Label::builder()
        .wrap(true)
        .justify(gtk::Justification::Center)
        .build();
    subtitle.set_widget_name("connection-subtitle");
    content.append(&subtitle);
    let spinner = adw::Spinner::builder()
        .halign(gtk::Align::Center)
        .visible(false)
        .build();
    spinner.set_widget_name("connection-spinner");
    content.append(&spinner);
    let connect = gtk::Button::with_label(&gettext("Sign In…"));
    connect.add_css_class("suggested-action");
    connect.add_css_class("pill");
    content.append(&connect);
    let personal = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let guide = crate::ui::components::google_setup_guide::GoogleSetupGuide::new();
    personal.append(guide.widget());
    let create = gtk::Button::with_label(&gettext("Create personal credentials"));
    let import = gtk::Button::with_label(&gettext("Import credentials"));
    guide.gate(&create);
    guide.gate(&import);
    if crate::application::config().google_oauth_file.is_none() {
        guide.gate(&connect);
    }
    personal.append(&create);
    personal.append(&import);
    content.append(&personal);
    let copy = gtk::Button::builder()
        .label(gettext("Copy Link"))
        .sensitive(false)
        .tooltip_text(gettext("Available after starting sign-in"))
        .build();
    copy.add_css_class("pill");
    content.append(&copy);
    let help = gtk::Label::builder().label(gettext("Copy the authorization link to continue in a different browser after starting sign-in."))
        .wrap(true).justify(gtk::Justification::Center).css_classes(["dim-label"]).build();
    content.append(&help);
    let feedback = gtk::Label::builder()
        .wrap(true)
        .selectable(true)
        .justify(gtk::Justification::Center)
        .visible(false)
        .build();
    content.append(&feedback);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(560)
        .child(&content)
        .build();
    toolbar.set_content(Some(&scroll));
    window.set_content(Some(&toolbar));
    let view = ConnectionView {
        window,
        connect,
        personal,
        guide,
        create,
        import,
        copy,
        title,
        subtitle,
        spinner,
        feedback,
        browser_only: Rc::default(),
    };
    view.set_waiting(false);
    view
}
