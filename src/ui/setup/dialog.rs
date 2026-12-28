//! Dialog composition. Controllers see semantic events and render state only.
use super::{
    models::{SetupState, Step},
    pages::*,
};
use crate::services::setup::{self, RegisteredProvider};
use adw::{gtk, prelude::*};
use drivesync_engine::ProviderId;
use std::rc::Rc;

pub(super) enum Event {
    Provider(ProviderId, bool),
    SelectFolders(bool),
    RemoveFolder(String),
    PlaceFolder(String),
    Preferences(bool, drivesync_engine::SynchronizationPreferences),
    Back,
    Continue,
    Nickname(String),
    Connect,
    CreateCredentials,
    ActivateApi,
    ImportCredentials,
    Copy,
    ChooseLocal,
    ChooseRemote,
    Disconnect,
}
/// Owns presentation widgets privately; the window is weak to permit dismissal
/// while engine operations are still completing.
pub(super) struct SetupDialog {
    window: gtk::glib::WeakRef<gtk::Window>,
    root: adw::ToolbarView,
    stack: gtk::Stack,
    title: adw::WindowTitle,
    progress: gtk::ProgressBar,
    back: gtk::Button,
    activation: ActivationPage,
    next: gtk::Button,
    disconnect: gtk::Button,
    version: gtk::Label,
    website: gtk::Button,
    feedback: gtk::Label,
    spinner: adw::Spinner,
    provider: ProviderPage,
    connection: ConnectionPage,
    mode: ModePage,
    folders: FolderSelectionPage,
    review: ReviewPage,
    preferences: PreferencesPage,
}
impl SetupDialog {
    pub(crate) fn new(window: &gtk::Window, providers: &[RegisteredProvider]) -> Self {
        window.set_title(Some(&gettextrs::gettext("Set up account")));
        window.set_default_size(1000, 720);
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("style.css"));
        gtk::style_context_add_provider_for_display(
            &gtk::prelude::WidgetExt::display(window),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        window.connect_destroy(move |window| {
            gtk::style_context_remove_provider_for_display(
                &gtk::prelude::WidgetExt::display(window),
                &css,
            )
        });
        window.set_widget_name("drivesync-account-setup");
        let toolbar = adw::ToolbarView::new();
        // Let scrollable pages adapt to the available window size.
        let header = adw::HeaderBar::new();
        let title = adw::WindowTitle::new("DriveSync", "");
        header.set_title_widget(Some(&title));
        let back = gtk::Button::with_label(&gettextrs::gettext("Back"));
        back.set_widget_name("setup-back");
        back.set_tooltip_text(Some(&gettextrs::gettext("Back")));
        toolbar.add_top_bar(&header);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let stack = gtk::Stack::builder()
            .vexpand(true)
            .hhomogeneous(false)
            .vhomogeneous(false)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(180)
            .build();
        let provider = ProviderPage::new(providers);
        let connection = ConnectionPage::new();
        let mode = ModePage::new();
        let folders = FolderSelectionPage::new();
        let review = ReviewPage::new();
        let preferences = PreferencesPage::new();
        let preferences_scroll = crate::ui::scroll(preferences.widget(), 760);
        preferences_scroll.set_widget_name("setup-preferences-scroll");
        preferences_scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        stack.add_named(&preferences_scroll, Some("preferences"));
        let provider_scroll = crate::ui::scroll(provider.widget(), 1000);
        provider_scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        provider_scroll.set_widget_name("setup-provider-scroll");
        stack.add_named(&provider_scroll, Some("provider"));
        let connection_scroll = crate::ui::scroll(connection.widget(), 760);
        connection_scroll.set_widget_name("setup-connection-scroll");
        connection_scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        stack.add_named(&connection_scroll, Some("connection"));
        let mode_scroll = crate::ui::scroll(mode.widget(), 760);
        mode_scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        mode_scroll.set_widget_name("setup-mode-scroll");
        stack.add_named(&mode_scroll, Some("mode"));
        let configuration_scroll = crate::ui::scroll(folders.widget(), 760);
        configuration_scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        configuration_scroll.set_widget_name("setup-folders-scroll");
        stack.add_named(&configuration_scroll, Some("folders"));
        let review_scroll = crate::ui::scroll(review.widget(), 760);
        review_scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        review_scroll.set_widget_name("setup-review-scroll");
        stack.add_named(&review_scroll, Some("review"));
        let activation = ActivationPage::new();
        let activation_scroll = crate::ui::scroll(activation.widget(), 760);
        activation_scroll.set_widget_name("setup-activation-scroll");
        activation_scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        stack.add_named(&activation_scroll, Some("activation"));
        let progress = gtk::ProgressBar::new();
        progress.set_widget_name("setup-progress");
        progress.set_margin_start(24);
        progress.set_margin_end(24);
        body.append(&progress);
        body.append(&stack);
        let feedback = gtk::Label::builder()
            .wrap(true)
            .selectable(true)
            .margin_start(24)
            .margin_end(24)
            .build();
        feedback.set_widget_name("setup-feedback");
        let spinner = adw::Spinner::new();
        spinner.set_halign(gtk::Align::Center);
        spinner.set_visible(false);
        body.append(&spinner);
        body.append(&feedback);
        let next = gtk::Button::builder()
            .label(gettextrs::gettext("Continue"))
            .css_classes(["suggested-action"])
            .build();
        next.set_widget_name("setup-continue");
        let disconnect = gtk::Button::builder()
            .label(gettextrs::gettext("Cancel"))
            .build();
        disconnect.set_widget_name("setup-disconnect");
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        actions.set_hexpand(true);
        actions.set_margin_start(24);
        actions.set_margin_end(24);
        actions.set_margin_bottom(24);
        actions.append(&disconnect);
        let version = gtk::Label::builder()
            .label(crate::core::build_info::VERSION)
            .tooltip_text(format!(
                "Source revision: {}",
                crate::core::build_info::REVISION
            ))
            .css_classes(["dim-label", "caption"])
            .selectable(true)
            .valign(gtk::Align::Center)
            .build();
        version.set_widget_name("setup-version");
        actions.append(&version);
        // Beside the actions, since the review page has no height to spare.
        let website = gtk::Button::builder()
            .label(gettextrs::gettext("Visit the DriveSync Website"))
            .tooltip_text(gettextrs::gettext("Open the website in your browser"))
            .css_classes(["flat"])
            .build();
        website.set_widget_name("setup-website");
        website.connect_clicked(|button| {
            crate::ui::components::open_uri(button, crate::core::build_info::WEBSITE_URL);
        });
        // The step shows the button; the holder hides it where actions are stacked.
        let website_holder = adw::Bin::builder().child(&website).build();
        actions.append(&website_holder);
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        actions.append(&spacer);
        actions.append(&back);
        actions.append(&next);
        body.append(&actions);
        let adaptive = adw::BreakpointBin::new();
        adaptive.set_size_request(360, 360);
        adaptive.set_child(Some(&body));
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            480.0,
            adw::LengthUnit::Sp,
        ));
        narrow.add_setter(
            &actions,
            "orientation",
            Some(&gtk::Orientation::Vertical.to_value()),
        );
        narrow.add_setter(&spacer, "visible", Some(&false.to_value()));
        narrow.add_setter(&website_holder, "visible", Some(&false.to_value()));
        adaptive.add_breakpoint(narrow);
        toolbar.set_content(Some(&adaptive));
        Self {
            root: toolbar,
            window: window.downgrade(),
            stack,
            title,
            progress,
            back,
            activation,
            next,
            disconnect,
            version,
            website,
            feedback,
            spinner,
            provider,
            connection,
            mode,
            folders,
            review,
            preferences,
        }
    }
    pub(crate) fn widget(&self) -> &adw::ToolbarView {
        &self.root
    }
    pub(crate) fn window(&self) -> Option<gtk::Window> {
        self.window.upgrade()
    }
    pub(crate) fn on_event(&self, callback: Rc<dyn Fn(Event)>) {
        let cb = callback.clone();
        self.provider.on_selected(Rc::new(move |id, selected| {
            cb(Event::Provider(id, selected))
        }));
        let cb = callback.clone();
        self.folders
            .on_nickname(move |text| cb(Event::Nickname(text)));
        let cb = callback.clone();
        self.preferences
            .on_changed(move |on_demand, policy| cb(Event::Preferences(on_demand, policy)));
        let cb = callback.clone();
        self.back.connect_clicked(move |_| cb(Event::Back));
        let cb = callback.clone();
        self.next.connect_clicked(move |_| cb(Event::Continue));
        let cb = callback.clone();
        self.activation.on_open(move || cb(Event::ActivateApi));
        let cb = callback.clone();
        self.connection.on_connect(move || cb(Event::Connect));
        let cb = callback.clone();
        self.connection.on_copy(move || cb(Event::Copy));
        let cb = callback.clone();
        self.connection
            .on_create(move || cb(Event::CreateCredentials));
        let cb = callback.clone();
        self.connection
            .on_import(move || cb(Event::ImportCredentials));
        let cb = callback.clone();
        self.mode
            .on_changed(move |selected| cb(Event::SelectFolders(selected)));
        let cb = callback.clone();
        self.folders
            .on_remove(move |folder| cb(Event::RemoveFolder(folder)));
        let cb = callback.clone();
        self.folders
            .on_place(move |folder| cb(Event::PlaceFolder(folder)));
        let cb = callback.clone();
        self.folders.on_choose(move || cb(Event::ChooseLocal));
        let cb = callback.clone();
        self.folders
            .on_choose_remote(move || cb(Event::ChooseRemote));
        self.disconnect
            .connect_clicked(move |_| callback(Event::Disconnect));
    }
    pub(crate) fn render(&self, state: &SetupState) {
        self.stack
            .set_visible_child_name(if state.step == Step::Credentials {
                "connection"
            } else {
                state.step.name()
            });
        self.title.set_subtitle(&if state.folders_only {
            String::new()
        } else {
            state.title()
        });
        self.progress.set_visible(!state.folders_only);
        self.progress.set_fraction(state.progress());
        self.progress.set_tooltip_text(Some(&state.title()));
        self.progress
            .update_property(&[gtk::accessible::Property::Label(&state.title())]);
        self.back
            .set_visible(!state.folders_only && state.step != Step::Provider);
        self.version.set_visible(state.step == Step::Provider);
        self.website
            .set_visible(!state.folders_only && state.step == Step::Review);
        self.back.set_sensitive(!state.busy);
        self.activation.update(state.busy, &state.feedback);
        self.next.set_label(&if state.busy {
            gettextrs::gettext("Please wait…")
        } else if state.folders_only {
            gettextrs::gettext("Save")
        } else if state.step == Step::Review {
            gettextrs::gettext("Finish setup")
        } else if state.step == Step::Activation {
            gettextrs::gettext("I've enabled it — verify")
        } else {
            gettextrs::gettext("Continue")
        });
        self.next.set_widget_name(if state.step == Step::Review {
            "setup-start"
        } else {
            "setup-continue"
        });
        self.next
            .set_visible(state.step != Step::Connection || state.authorized());
        self.next
            .set_sensitive(if state.folders_only || state.step == Step::Review {
                state.can_finish()
            } else {
                state.can_continue()
            });
        self.disconnect
            .set_visible(state.folders_only || state.account.is_some());
        self.disconnect.set_sensitive(!state.busy);

        self.spinner
            .set_visible(state.busy && !matches!(state.step, Step::Connection | Step::Activation));
        self.feedback.set_label(&state.feedback);
        self.feedback
            .set_visible(state.step != Step::Activation && !state.feedback.is_empty());
        self.provider
            .set_selected(state.provider.as_ref().map(|v| &v.id), !state.busy);
        let provider = state
            .provider
            .as_ref()
            .map(|v| v.name.as_str())
            .unwrap_or("");
        let account = state.account.as_ref().map(|v| {
            v.email
                .as_deref()
                .or(v.display_name.as_deref())
                .unwrap_or(&v.provider_user_id)
        });
        self.connection.update(
            state.provider.as_ref(),
            account.filter(|_| state.authorized() || state.remote_authorization_required),
            state.busy,
            state.signing_in && !state.closing,
            state.authorization_url.is_some(),
            (
                state.remote_authorization_required,
                state.step == Step::Credentials,
                state.cancelling_sign_in,
            ),
        );
        let path = state.draft.local_uri.as_deref().map(|uri| {
            state
                .saved_configuration
                .as_ref()
                .filter(|saved| saved.local_uri == uri)
                .map(|saved| saved.local_display_path.clone())
                .unwrap_or_else(|| setup::display_path(uri))
        });
        let remote = state.remote_path();
        self.mode.update(state.select_folders, !state.busy);
        self.folders.set_folders_only(state.folders_only);
        self.folders.set_selected(
            state.select_folders.then_some(state.folders.as_slice()),
            path.as_deref(),
            !state.busy && state.authorized(),
            state.folders_only,
        );
        self.folders.set_provider(state.provider_id());
        self.folders.set_direct_access(
            state
                .draft
                .local_uri
                .as_deref()
                .map(setup::is_direct_folder),
        );
        self.folders.update(
            path.as_deref(),
            remote.as_deref(),
            &state.account_nickname,
            !state.busy && state.authorized(),
        );
        let nickname = state.account_nickname.trim();
        let review_account = if nickname.is_empty() {
            account.unwrap_or("").to_owned()
        } else {
            format!("{nickname} · {}", account.unwrap_or(""))
        };
        self.preferences.update(
            state.provider_id(),
            state.on_demand,
            state.preferences,
            !state.busy,
        );
        self.review.update(
            provider,
            &review_account,
            &if state.select_folders {
                let local = path.as_deref().unwrap_or_default();
                let places = state
                    .folders
                    .iter()
                    .map(|folder| folder.display_path(local));
                places.collect::<Vec<_>>().join("\n")
            } else {
                path.clone().unwrap_or_default()
            },
            remote.as_deref().unwrap_or(""),
            (state.on_demand, state.preferences),
        );
    }
    pub(crate) fn copy_authorization_url(&self, url: &str) {
        if let Some(window) = self.window() {
            window.clipboard().set_text(url);
        }
    }
}
