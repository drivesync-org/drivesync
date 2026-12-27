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
    pub(crate) fn set_account(&self, account: Option<&Account>) {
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
                    render(&cards, &feedback, &configuration, &provider);
                    widget.set_visible(true);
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
    fn remote_folders_open_by_identity_or_by_path() {
        let mut configuration = Configuration {
            remote_id: "folder-id".into(),
            remote_path: "My Drive / Folder".into(),
            on_demand: false,
            preferences: Default::default(),
            account_id: drivesync_engine::AccountId("fixture-account".into()),
            local_uri: String::new(),
            local_display_path: String::new(),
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
