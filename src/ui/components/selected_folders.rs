//! Editable list of the cloud folders selected for an account, one card for each.
use crate::services::configuration::{LocalFolder, SelectedFolder};
use adw::{gtk, prelude::*};
use gettextrs::gettext;
use std::{cell::RefCell, rc::Rc};

type Callback = Rc<RefCell<Option<Rc<dyn Fn(String)>>>>;

/// The card of a folder, with its remote and local folders as in Single folder mode.
struct Card {
    group: adw::PreferencesGroup,
    choose: [gtk::Button; 2],
    remove: gtk::Button,
}

/// Shows what its owner keeps; every change is only requested.
#[derive(Clone)]
pub(crate) struct SelectedFolders {
    root: adw::PreferencesGroup,
    list: gtk::Box,
    add: adw::ButtonRow,
    shown: Rc<RefCell<(Vec<SelectedFolder>, String)>>,
    cards: Rc<RefCell<Vec<Card>>>,
    removed: Callback,
    replaced: Callback,
    placed: Callback,
}

impl SelectedFolders {
    pub(crate) fn new() -> Self {
        let root = adw::PreferencesGroup::new();
        root.set_widget_name("selected-folders");
        let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
        let list = gtk::Box::new(gtk::Orientation::Vertical, 18);
        list.set_visible(false);
        content.append(&list);
        let add = adw::ButtonRow::builder()
            .title(gettext("Add Folder"))
            .start_icon_name("list-add-symbolic")
            .build();
        add.set_widget_name("selected-folders-add");
        let last = adw::PreferencesGroup::new();
        last.add(&add);
        content.append(&last);
        root.add(&content);
        Self {
            root,
            list,
            add,
            shown: Rc::default(),
            cards: Rc::default(),
            removed: Rc::default(),
            replaced: Rc::default(),
            placed: Rc::default(),
        }
    }

    pub(crate) fn widget(&self) -> &adw::PreferencesGroup {
        &self.root
    }

    pub(crate) fn on_add(&self, callback: impl Fn() + 'static) {
        self.add.connect_activated(move |_| callback());
    }

    /// Reports the identifier of the folder to take off the list.
    pub(crate) fn on_remove(&self, callback: impl Fn(String) + 'static) {
        self.removed.replace(Some(Rc::new(callback)));
    }

    /// Reports the identifier of the folder that asks for another remote folder.
    pub(crate) fn on_replace(&self, callback: impl Fn(String) + 'static) {
        self.replaced.replace(Some(Rc::new(callback)));
    }

    /// Reports the identifier of the folder that asks for another local folder.
    pub(crate) fn on_place(&self, callback: impl Fn(String) + 'static) {
        self.placed.replace(Some(Rc::new(callback)));
    }

    /// `local` is the account's local folder. `keep_one` refuses to remove the last folder, for an account that already synchronizes.
    pub(crate) fn update(
        &self,
        folders: &[SelectedFolder],
        local: &str,
        enabled: bool,
        keep_one: bool,
    ) {
        self.add.set_sensitive(enabled);
        let shown = (folders.to_vec(), local.to_owned());
        if *self.shown.borrow() != shown {
            self.fill(&shown.0, local);
            self.shown.replace(shown);
        }
        for card in self.cards.borrow().iter() {
            for choose in &card.choose {
                choose.set_sensitive(enabled);
            }
            card.remove
                .set_sensitive(enabled && !(keep_one && folders.len() == 1));
        }
    }

    fn fill(&self, folders: &[SelectedFolder], local: &str) {
        for card in self.cards.take() {
            self.list.remove(&card.group);
        }
        self.list.set_visible(!folders.is_empty());
        for folder in folders {
            let button = |button: gtk::Button, label: String, asked: &Callback| {
                let label = label.replace("{folder}", &folder.name);
                button.set_tooltip_text(Some(&label));
                button.set_valign(gtk::Align::Center);
                button.update_property(&[gtk::accessible::Property::Label(&label)]);
                let (id, asked) = (folder.id.clone(), asked.clone());
                button.connect_clicked(move |_| {
                    let callback = asked.borrow().clone();
                    if let Some(callback) = callback {
                        callback(id.clone());
                    }
                });
                button
            };
            let group = adw::PreferencesGroup::builder()
                .title(gtk::glib::markup_escape_text(&folder.name))
                .build();
            let remove = button(
                gtk::Button::from_icon_name("list-remove-symbolic"),
                gettext("Remove {folder}"),
                &self.removed,
            );
            remove.add_css_class("flat");
            group.set_header_suffix(Some(&remove));
            let row = |title: String, path: &str, icon: &str, choose: &gtk::Button| {
                let row = crate::ui::row(&title, path, icon);
                row.set_subtitle_lines(0);
                row.add_suffix(choose);
                row.set_activatable_widget(Some(choose));
                group.add(&row);
            };
            let remote = button(
                gtk::Button::with_label(&gettext("Choose…")),
                gettext("Choose the remote folder of {folder}"),
                &self.replaced,
            );
            row(
                gettext("Remote folder"),
                &folder.remote_path,
                "folder-remote-symbolic",
                &remote,
            );
            let place = button(
                gtk::Button::with_label(&gettext("Choose…")),
                gettext("Choose the local folder of {folder}"),
                &self.placed,
            );
            row(
                gettext("Local folder"),
                &folder.display_path(local),
                "folder-symbolic",
                &place,
            );
            self.list.append(&group);
            self.cards.borrow_mut().push(Card {
                group,
                choose: [remote, place],
                remove,
            });
        }
    }
}

/// Asks for the local folder of a selected one. `Ok(None)` when the user gives up.
pub(crate) async fn choose_place(
    parent: &gtk::Window,
    folder: &SelectedFolder,
    local: &str,
) -> Result<Option<LocalFolder>, String> {
    let title = gettext("Choose the local folder of {folder}").replace("{folder}", &folder.name);
    let dialog = gtk::FileDialog::builder().title(title).modal(true).build();
    let shown = match &folder.local {
        Some(place) => gtk::gio::File::for_uri(&place.uri),
        None => gtk::gio::File::for_uri(local),
    };
    dialog.set_initial_folder(Some(&shown));
    let file = match dialog.select_folder_future(Some(parent)).await {
        Ok(file) => file,
        Err(error)
            if error.matches(gtk::DialogError::Dismissed)
                || error.matches(gtk::DialogError::Cancelled) =>
        {
            return Ok(None)
        }
        Err(_) => {
            return Err(gettext(
                "The folder chooser could not be opened. Try again.",
            ))
        }
    };
    let uri = file.uri().to_string();
    if crate::services::setup::check_local_folder(&uri)
        .await
        .is_err()
    {
        return Err(gettext(
            "The selected folder is unavailable. Choose another folder.",
        ));
    }
    Ok(Some(LocalFolder {
        display_path: crate::services::setup::display_path(&uri),
        uri,
    }))
}
