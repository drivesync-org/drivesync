//! Account-bound cards that open the saved local and remote folders.
use crate::services::{configuration::Configuration, service_name::named, setup::FolderAddress};
use adw::{gtk, prelude::*};
use drivesync_engine::{Account, ProviderId};
use gettextrs::gettext;
use gtk::{gio, glib};
use std::cell::Cell;
use std::rc::Rc;

/// Two stacked shortcuts are rebuilt whenever the selected account changes.
#[derive(Clone)]
pub(crate) struct FolderShortcuts {
    pub(crate) widget: gtk::Box,
    cards: gtk::Box,
    feedback: gtk::Label,
    generation: Rc<Cell<u64>>,
}

impl FolderShortcuts {
    pub(crate) fn new() -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 6);
        widget.set_widget_name("folder-shortcuts");
        widget.set_visible(false);
        // One card with both folders stacked, so long paths keep the full width.
        let cards = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["card"])
            .overflow(gtk::Overflow::Hidden)
            .build();
        cards.set_widget_name("folder-shortcut-cards");
        let feedback = gtk::Label::builder()
            .wrap(true)
            .xalign(0.0)
            .css_classes(["dim-label", "caption"])
            .visible(false)
            .build();
        feedback.set_widget_name("folder-shortcuts-feedback");
        widget.append(&cards);
        widget.append(&feedback);
        Self {
            widget,
            cards,
            feedback,
            generation: Rc::default(),
        }
    }

    /// Clears previous cards before loading the selected account's configuration.
    pub(crate) fn set_account(
        &self,
        account: Option<&Account>,
        engine: Option<&crate::client::EngineClient>,
    ) {
        let generation = self.generation.get().wrapping_add(1);
        self.generation.set(generation);
        while let Some(child) = self.cards.first_child() {
            self.cards.remove(&child);
        }
        self.feedback.set_label("");
        self.feedback.set_visible(false);
        let Some(account) = account else {
            self.widget.set_visible(false);
            return;
        };
        let id = account.id.clone();
        let engine = engine.cloned();
        let provider = account.provider.clone();
        let generations = self.generation.clone();
        let cards = self.cards.downgrade();
        let feedback = self.feedback.downgrade();
        let widget = self.widget.downgrade();
        glib::spawn_future_local(async move {
            let result = crate::services::configuration::load(&id).await;
            if generations.get() != generation {
                return;
            }
            let (Some(cards), Some(feedback), Some(widget)) =
                (cards.upgrade(), feedback.upgrade(), widget.upgrade())
            else {
                return;
            };
            match result {
                Ok(Some(configuration)) => {
                    if configuration.folders.is_empty() {
                        render(&cards, &feedback, &configuration, &provider);
                        widget.set_visible(true);
                        return;
                    }
                    let states = render_selected(&cards, &feedback, &configuration, &provider);
                    widget.set_visible(true);
                    drop((cards, feedback, widget));
                    if let Some(engine) = engine {
                        let current = move || generations.get() == generation;
                        follow_states(engine, id, states, current).await;
                    }
                }
                Ok(None) => widget.set_visible(false),
                Err(_) => {
                    feedback.set_label(&gettext(
                        "Saved configuration could not be read. Your account has been preserved.",
                    ));
                    feedback.set_visible(true);
                    widget.set_visible(true);
                }
            }
        });
    }
}

fn render(
    cards: &gtk::Box,
    feedback: &gtk::Label,
    configuration: &Configuration,
    provider: &ProviderId,
) {
    let remote = card(
        "folder-remote-symbolic",
        "adw-external-link-symbolic",
        &named(gettext("Folder in Drive"), provider),
        &configuration.remote_path,
    );
    remote.set_widget_name("folder-shortcut-remote");
    let url = remote_folder(provider, configuration);
    remote.set_sensitive(url.is_some());
    let feedback = feedback.downgrade();
    let remote_feedback = feedback.clone();
    remote.connect_clicked(move |button| {
        if let Some(url) = url.clone() {
            launch(button, Target::Remote(url), remote_feedback.clone());
        }
    });
    cards.append(&remote);
    cards.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

    let local = card(
        "folder-symbolic",
        "folder-open-symbolic",
        &gettext("Folder on this computer"),
        &local_path(&configuration.local_display_path),
    );
    local.set_widget_name("folder-shortcut-local");
    let uri = configuration.local_uri.clone();
    local.connect_clicked(move |button| {
        launch(button, Target::Local(uri.clone()), feedback.clone());
    });
    cards.append(&local);
}

/// One line for the local folder, if it holds any of them, and one for each selected folder, whose state labels are
/// returned by the identifier of the choice.
fn render_selected(
    cards: &gtk::Box,
    feedback: &gtk::Label,
    configuration: &Configuration,
    provider: &ProviderId,
) -> Vec<(String, glib::WeakRef<gtk::Label>)> {
    if configuration.uses_account_folder() {
        let local = card(
            "folder-symbolic",
            "folder-open-symbolic",
            &gettext("Folder on this computer"),
            &local_path(&configuration.local_display_path),
        );
        local.set_widget_name("folder-shortcut-local");
        let (uri, notes) = (configuration.local_uri.clone(), feedback.downgrade());
        local.connect_clicked(move |button| {
            launch(button, Target::Local(uri.clone()), notes.clone());
        });
        cards.append(&local);
        let note = gtk::Label::builder()
            .label(gettext(
                "Files placed directly in this folder are not synchronized.",
            ))
            .xalign(0.0)
            .wrap(true)
            .margin_start(70)
            .margin_end(12)
            .margin_bottom(9)
            .css_classes(["caption", "dim-label"])
            .build();
        note.set_widget_name("folder-shortcut-note");
        cards.append(&note);
    }
    let mut states = Vec::new();
    for (folder, pair) in configuration.folders.iter().zip(configuration.pairs()) {
        if cards.first_child().is_some() {
            cards.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        }
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        line.set_widget_name("folder-shortcut-selected");
        let open = card(
            "folder-remote-symbolic",
            "folder-open-symbolic",
            &folder.name,
            &match &folder.local {
                Some(local) => format!(
                    "{}\n{}",
                    folder.remote_path,
                    local_path(&local.display_path)
                ),
                None => folder.remote_path.clone(),
            },
        );
        let (uri, notes) = (pair.local_uri.clone(), feedback.downgrade());
        open.connect_clicked(move |button| {
            launch(button, Target::Local(uri.clone()), notes.clone());
        });
        let state = gtk::Label::builder()
            .valign(gtk::Align::Center)
            .css_classes(["caption"])
            .build();
        if let Some(layout) = open.child().and_downcast::<gtk::Box>() {
            let before = layout.last_child().and_then(|icon| icon.prev_sibling());
            layout.insert_child_after(&state, before.as_ref());
        }
        states.push((folder.id.clone(), state.downgrade()));
        line.append(&open);
        if let Some(url) = remote_folder(provider, &pair) {
            let label = named(gettext("Folder in Drive"), provider);
            let cloud = gtk::Button::builder()
                .icon_name("adw-external-link-symbolic")
                .tooltip_text(&label)
                .valign(gtk::Align::Center)
                .margin_end(12)
                .css_classes(["flat", "circular"])
                .build();
            cloud.update_property(&[gtk::accessible::Property::Label(&format!(
                "{label}: {}",
                folder.name
            ))]);
            let notes = feedback.downgrade();
            cloud.connect_clicked(move |button| {
                launch(button, Target::Remote(url.clone()), notes.clone());
            });
            line.append(&cloud);
        }
        cards.append(&line);
    }
    states
}

/// Keeps the state labels current until the account is no longer the one shown.
async fn follow_states(
    engine: crate::client::EngineClient,
    account: drivesync_engine::AccountId,
    states: Vec<(String, glib::WeakRef<gtk::Label>)>,
    current: impl Fn() -> bool,
) {
    let Some(mut views) = engine.subscribe_account_synchronization_view(&account) else {
        return;
    };
    loop {
        let view = engine.selected_folders(account.clone()).await;
        if !current() {
            return;
        }
        for (id, label) in &states {
            let Some(label) = label.upgrade() else {
                return;
            };
            let folder = view
                .as_ref()
                .and_then(|view| view.folders.iter().find(|folder| &folder.id == id));
            let (text, tone) = folder.map_or((String::new(), None), |folder| {
                let (text, tone) = crate::services::sync_presentation::folder(&folder.state);
                (text, tone.style_class())
            });
            label.set_label(&text);
            label.set_css_classes(&["caption", tone.unwrap_or("dim-label")]);
        }
        // Several folders publish at once, and nobody reads faster than this.
        glib::timeout_future(std::time::Duration::from_millis(500)).await;
        if views.changed().await.is_none() || !current() {
            return;
        }
    }
}

fn card(icon: &str, suffix: &str, title: &str, subtitle: &str) -> gtk::Button {
    let layout = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    layout.set_margin_top(12);
    layout.set_margin_bottom(12);
    layout.set_margin_start(16);
    layout.set_margin_end(16);
    let leading = gtk::Image::from_icon_name(icon);
    leading.set_pixel_size(32);
    leading.set_valign(gtk::Align::Center);
    leading.add_css_class("accent");
    layout.append(&leading);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    let title_label = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["heading"])
        .build();
    let subtitle_label = gtk::Label::builder()
        .label(subtitle)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .css_classes(["dim-label"])
        .build();
    text.append(&title_label);
    text.append(&subtitle_label);
    layout.append(&text);
    let trailing = gtk::Image::from_icon_name(suffix);
    trailing.set_valign(gtk::Align::Center);
    trailing.add_css_class("dim-label");
    layout.append(&trailing);
    let button = gtk::Button::builder()
        .hexpand(true)
        .halign(gtk::Align::Fill)
        .child(&layout)
        .css_classes(["flat"])
        .build();
    button.set_tooltip_text(Some(subtitle));
    button.update_property(&[gtk::accessible::Property::Label(&format!(
        "{title}: {subtitle}"
    ))]);
    button
}

enum Target {
    Local(String),
    Remote(String),
}

fn launch(button: &gtk::Button, target: Target, feedback: glib::WeakRef<gtk::Label>) {
    let Some(parent) = button.root().and_downcast::<gtk::Window>() else {
        return;
    };
    button.set_sensitive(false);
    let button = button.downgrade();
    glib::spawn_future_local(async move {
        let result = match target {
            Target::Local(uri) => {
                gtk::FileLauncher::new(Some(&gio::File::for_uri(&uri)))
                    .launch_future(Some(&parent))
                    .await
            }
            Target::Remote(url) => {
                gtk::UriLauncher::new(&url)
                    .launch_future(Some(&parent))
                    .await
            }
        };
        if let Some(button) = button.upgrade() {
            button.set_sensitive(true);
        }
        let Some(feedback) = feedback.upgrade() else {
            return;
        };
        match result {
            Ok(()) => {
                feedback.set_label("");
                feedback.set_visible(false);
            }
            Err(error) => {
                feedback.set_label(&error.to_string());
                feedback.set_visible(true);
            }
        }
    });
}

/// The web address of the configured folder of an account of `provider`, if it is registered.
pub(crate) fn remote_folder(
    provider: &ProviderId,
    configuration: &Configuration,
) -> Option<String> {
    crate::services::setup::list_providers()
        .into_iter()
        .find(|registered| &registered.id == provider)
        .map(|registered| remote_url(registered.folder_address, configuration))
}

/// The web address of the configured remote folder.
fn remote_url(address: FolderAddress, configuration: &Configuration) -> String {
    let escaped = |segment: &str| glib::uri_escape_string(segment, None::<&str>, false);
    match address {
        FolderAddress::Personal { work, .. } if !configuration.remote_id.contains('!') => {
            work.to_owned()
        }
        FolderAddress::Identity(prefix) | FolderAddress::Personal { prefix, .. } => {
            format!("{prefix}{}", escaped(&configuration.remote_id))
        }
        // The saved path starts at the root. Services addressed by path refuse "/" in names,
        // so the separator is never part of one.
        FolderAddress::Path(prefix) => configuration
            .remote_path
            .split(" / ")
            .skip(1)
            .fold(prefix.to_owned(), |url, name| {
                format!("{url}/{}", escaped(name))
            }),
    }
}

/// Shortens paths inside the home directory for compact presentation.
fn local_path(path: &str) -> String {
    let home = glib::home_dir();
    let Ok(rest) = std::path::Path::new(&path).strip_prefix(&home) else {
        return path.to_owned();
    };
    if rest.as_os_str().is_empty() {
        "~".into()
    } else {
        format!("~/{}", rest.display())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::setup;

    #[test]
    fn home_paths_are_abbreviated_without_changing_other_locations() {
        let home = glib::home_dir();
        let uri = gio::File::for_path(home.join("DriveSync/Pessoal"))
            .uri()
            .to_string();
        assert_eq!(
            local_path(&setup::display_path(&uri)),
            "~/DriveSync/Pessoal"
        );
        let outside = gio::File::for_path("/tmp/drivesync-shortcut")
            .uri()
            .to_string();
        assert_eq!(
            local_path(&setup::display_path(&outside)),
            "/tmp/drivesync-shortcut"
        );
    }

    #[test]
    #[ignore = "requires an isolated GTK display"]
    fn selected_folders_show_their_own_places_and_states() {
        if let Ok(directory) = std::env::var("DRIVESYNC_UI_LOCALE_DIR") {
            crate::core::i18n::init();
            gettextrs::bindtextdomain("drivesync", directory).unwrap();
        }
        adw::init().unwrap();
        let shortcuts = FolderShortcuts::new();
        let mut folders = Vec::new();
        for path in ["My Drive / Photos", "My Drive / Trips / Photos", "Projects"] {
            folders.push(crate::services::configuration::SelectedFolder::new(
                path.into(),
                path.into(),
                &folders,
            ));
        }
        let configuration = Configuration {
            remote_id: String::new(),
            remote_path: String::new(),
            on_demand: false,
            preferences: Default::default(),
            account_id: drivesync_engine::AccountId("fixture-account".into()),
            local_uri: "file:///home/alex/DriveSync/Personal".into(),
            local_display_path: "/home/alex/DriveSync/Personal".into(),
            folders,
        };
        let states = render_selected(
            &shortcuts.cards,
            &shortcuts.feedback,
            &configuration,
            &ProviderId("google".into()),
        );
        shortcuts.widget.set_visible(true);
        assert_eq!(states.len(), 3);
        for (index, (_, label)) in states.iter().enumerate() {
            let text = ["Synchronized", "Synchronizing", "Attention required"][index];
            let label = label.upgrade().unwrap();
            label.set_label(&gettext(text));
            label.set_css_classes(&["caption", ["success", "dim-label", "warning"][index]]);
        }
        let window = adw::Window::builder()
            .content(&shortcuts.widget)
            .default_width(640)
            .build();
        window.present();
        crate::ui::setup::tests::capture_setup_page(&window, "dashboard-selected-folders");
        window.close();
    }

    #[test]
    fn remote_folders_open_by_identity_or_by_path() {
        let mut configuration = Configuration {
            remote_id: "folder-id".into(),
            remote_path: "My Drive / Folder".into(),
            on_demand: false,
            preferences: Default::default(),
            account_id: drivesync_engine::AccountId("fixture-account".into()),
            local_uri: String::new(),
            local_display_path: String::new(),
            folders: Vec::new(),
        };
        let google = FolderAddress::Identity("https://drive.google.com/drive/folders/");
        assert_eq!(
            remote_url(google, &configuration),
            "https://drive.google.com/drive/folders/folder-id"
        );
        let onedrive = FolderAddress::Personal {
            prefix: "https://onedrive.live.com/?id=",
            work: "https://onedrive.cloud.microsoft/",
        };
        assert_eq!(
            remote_url(onedrive, &configuration),
            "https://onedrive.cloud.microsoft/"
        );
        configuration.remote_id = "1B86!105".into();
        assert_eq!(
            remote_url(onedrive, &configuration),
            "https://onedrive.live.com/?id=1B86%21105"
        );
        let dropbox = FolderAddress::Path("https://www.dropbox.com/home");
        configuration.remote_path = "Dropbox / Fotos 100% / ação".into();
        assert_eq!(
            remote_url(dropbox, &configuration),
            "https://www.dropbox.com/home/Fotos%20100%25/a%C3%A7%C3%A3o"
        );
        configuration.remote_path = "Dropbox".into();
        assert_eq!(
            remote_url(dropbox, &configuration),
            "https://www.dropbox.com/home"
        );
    }
}
