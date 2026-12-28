//! Editable list of the cloud folders selected for an account.
use crate::services::configuration::{LocalFolder, SelectedFolder};
use adw::{gtk, prelude::*};
use gettextrs::gettext;
use std::{cell::RefCell, rc::Rc};

type Callback = Rc<RefCell<Option<Rc<dyn Fn(String)>>>>;

/// A folder of the list, with the buttons that choose its local folder and take it off.
type Row = (adw::ActionRow, gtk::Button, gtk::Button);

/// Shows what its owner keeps; adding and removing are only requested.
#[derive(Clone)]
pub(crate) struct SelectedFolders {
    group: adw::PreferencesGroup,
    add: adw::ButtonRow,
    shown: Rc<RefCell<(Vec<SelectedFolder>, String)>>,
    rows: Rc<RefCell<Vec<Row>>>,
    removed: Callback,
    placed: Callback,
}

impl SelectedFolders {
    pub(crate) fn new() -> Self {
        let group = adw::PreferencesGroup::builder()
            .title(gettext("Synchronized folders"))
            .build();
        group.set_widget_name("selected-folders");
        let add = adw::ButtonRow::builder()
            .title(gettext("Add Folder"))
            .start_icon_name("list-add-symbolic")
            .build();
        add.set_widget_name("selected-folders-add");
        group.add(&add);
        Self {
            group,
            add,
            shown: Rc::default(),
            rows: Rc::default(),
            removed: Rc::default(),
            placed: Rc::default(),
        }
    }

    pub(crate) fn widget(&self) -> &adw::PreferencesGroup {
        &self.group
    }

    pub(crate) fn on_add(&self, callback: impl Fn() + 'static) {
        self.add.connect_activated(move |_| callback());
    }

    /// Reports the identifier of the folder to take off the list.
    pub(crate) fn on_remove(&self, callback: impl Fn(String) + 'static) {
        self.removed.replace(Some(Rc::new(callback)));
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
        for (_, place, remove) in self.rows.borrow().iter() {
            place.set_sensitive(enabled);
            remove.set_sensitive(enabled && !(keep_one && folders.len() == 1));
        }
    }

    fn fill(&self, folders: &[SelectedFolder], local: &str) {
        for (row, _, _) in self.rows.take() {
            self.group.remove(&row);
        }
        // The button stays last.
        self.group.remove(&self.add);
        for folder in folders {
            let row = adw::ActionRow::builder()
                .title(&folder.name)
                .subtitle(format!(
                    "{}\n{}",
                    folder.remote_path,
                    folder.display_path(local)
                ))
                .use_markup(false)
                .subtitle_lines(0)
                .build();
            row.add_prefix(&gtk::Image::from_icon_name("folder-remote-symbolic"));
            let button = |icon: &str, label: String, asked: &Callback| {
                let label = label.replace("{folder}", &folder.name);
                let button = gtk::Button::builder()
                    .icon_name(icon)
                    .tooltip_text(&label)
                    .valign(gtk::Align::Center)
                    .css_classes(["flat"])
                    .build();
                button.update_property(&[gtk::accessible::Property::Label(&label)]);
                let (id, asked) = (folder.id.clone(), asked.clone());
                button.connect_clicked(move |_| {
                    let callback = asked.borrow().clone();
                    if let Some(callback) = callback {
                        callback(id.clone());
                    }
                });
                row.add_suffix(&button);
                button
            };
            let place = button(
                "folder-open-symbolic",
                gettext("Choose the local folder of {folder}"),
                &self.placed,
            );
            place.set_widget_name("selected-folder-place");
            let remove = button(
                "list-remove-symbolic",
                gettext("Remove {folder}"),
                &self.removed,
            );
            self.group.add(&row);
            self.rows.borrow_mut().push((row, place, remove));
        }
        self.group.add(&self.add);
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
