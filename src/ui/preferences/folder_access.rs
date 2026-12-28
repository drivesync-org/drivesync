//! Folder Access page: which synchronized folders Flatpak limits, and how to free them.
use crate::services::{configuration, local_folder};
use adw::{gtk, prelude::*};
use drivesync_engine::ListAccountsRequest;
use gettextrs::gettext;

const FLATSEAL_URL: &str = "https://flathub.org/apps/com.github.tchx84.Flatseal";

/// Host paths of the synchronized folders whose changes are only found by checking them
/// from time to time.
pub(crate) async fn limited_folders(engine: &crate::client::EngineClient) -> Vec<String> {
    let request = ListAccountsRequest { provider: None };
    let Ok(accounts) = engine.list_accounts(request).await else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for account in accounts.accounts {
        let Ok(Some(configuration)) = configuration::load(&account.id).await else {
            continue;
        };
        for pair in configuration.pairs() {
            if local_folder::is_limited(&pair.local_uri) {
                paths.push(local_folder::display(&pair.local_uri));
            }
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

pub(super) fn build(context: &crate::application::Context) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    let folders = adw::PreferencesGroup::new();
    page.add(&folders);
    let steps = steps();
    page.add(&steps);
    show(&folders, &steps, &[]);
    if let Some(engine) = context.engine.borrow().clone() {
        let (folders, steps) = (folders.downgrade(), steps.downgrade());
        gtk::glib::spawn_future_local(async move {
            let paths = limited_folders(&engine).await;
            if let (Some(folders), Some(steps)) = (folders.upgrade(), steps.upgrade()) {
                show(&folders, &steps, &paths);
            }
        });
    }
    page
}

fn show(folders: &adw::PreferencesGroup, steps: &adw::PreferencesGroup, paths: &[String]) {
    steps.set_visible(!paths.is_empty());
    if paths.is_empty() {
        folders.set_title(&gettext("Every folder is followed in real time"));
        folders.set_description(Some(&gettext("There is nothing to adjust.")));
        return;
    }
    folders.set_title(&gettext("Slower Folders"));
    folders.set_description(Some(&gettext(
        "Flatpak limits the access to these folders. Changes you make in them can take up to 30 seconds to be noticed.",
    )));
    for path in paths {
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(path)
            .build();
        row.set_widget_name("preferences-limited-folder");
        let copy = gtk::Button::builder()
            .icon_name("edit-copy-symbolic")
            .tooltip_text(gettext("Copy the folder path"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let path = path.clone();
        copy.connect_clicked(move |button| button.clipboard().set_text(&path));
        row.add_suffix(&copy);
        folders.add(&row);
    }
}

fn steps() -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("How to Solve"))
        .build();
    let open = adw::ActionRow::builder()
        .title(gettext("1. Open Flatseal and select DriveSync"))
        .subtitle(gettext("Flatseal is a free app. Select to install it."))
        .activatable(true)
        .build();
    open.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
    open.connect_activated(|row| crate::ui::components::open_uri(row, FLATSEAL_URL));
    group.add(&open);
    for (title, subtitle) in [
        (
            gettext("2. Under Filesystem, add the folder to Other files"),
            gettext("Use the copy button above and paste the path."),
        ),
        (
            gettext("3. Choose Quit in the DriveSync menu and open it again"),
            gettext("Your files and settings stay as they are."),
        ),
    ] {
        group.add(
            &adw::ActionRow::builder()
                .title(title)
                .subtitle(subtitle)
                .build(),
        );
    }
    group
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an isolated GTK display"]
    fn the_steps_are_offered_only_for_limited_folders() {
        if let Ok(directory) = std::env::var("DRIVESYNC_UI_LOCALE_DIR") {
            crate::core::i18n::init();
            gettextrs::bindtextdomain("drivesync", directory).unwrap();
        }
        adw::init().unwrap();
        let page = adw::PreferencesPage::new();
        let folders = adw::PreferencesGroup::new();
        let steps = steps();
        show(&folders, &steps, &[]);
        assert!(!steps.is_visible());
        let paths = ["/home/alex/Documentos/A & B", "/home/alex/Imagens"].map(String::from);
        show(&folders, &steps, &paths);
        assert!(steps.is_visible());
        page.add(&folders);
        page.add(&steps);
        let window = adw::Window::builder()
            .content(&page)
            .default_width(640)
            .default_height(560)
            .build();
        window.present();
        crate::ui::setup::tests::capture_setup_page(&window, "preferences-folder-access");
        window.close();
    }
}
