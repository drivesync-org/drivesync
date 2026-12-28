//! Editable list of the cloud folders selected for an account.
use crate::services::configuration::SelectedFolder;
use adw::{gtk, prelude::*};
use gettextrs::gettext;
use std::{cell::RefCell, rc::Rc};

type Removed = Rc<RefCell<Option<Rc<dyn Fn(String)>>>>;

/// Shows what its owner keeps; adding and removing are only requested.
#[derive(Clone)]
pub(crate) struct SelectedFolders {
    group: adw::PreferencesGroup,
    add: adw::ButtonRow,
    shown: Rc<RefCell<(Vec<SelectedFolder>, String)>>,
    rows: Rc<RefCell<Vec<(adw::ActionRow, gtk::Button)>>>,
    removed: Removed,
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

    /// `keep_one` refuses to remove the last folder, for an account that already synchronizes.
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
        for (_, remove) in self.rows.borrow().iter() {
            remove.set_sensitive(enabled && !(keep_one && folders.len() == 1));
        }
    }

    fn fill(&self, folders: &[SelectedFolder], local: &str) {
        for (row, _) in self.rows.take() {
            self.group.remove(&row);
        }
        // The button stays last.
        self.group.remove(&self.add);
        for folder in folders {
            let row = adw::ActionRow::builder()
                .title(&folder.name)
                .subtitle(format!(
                    "{}\n{}/{}",
                    folder.remote_path,
                    local.trim_end_matches('/'),
                    folder.name
                ))
                .use_markup(false)
                .subtitle_lines(0)
                .build();
            row.add_prefix(&gtk::Image::from_icon_name("folder-remote-symbolic"));
            let label = gettext("Remove {folder}").replace("{folder}", &folder.name);
            let remove = gtk::Button::builder()
                .icon_name("list-remove-symbolic")
                .tooltip_text(&label)
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            remove.update_property(&[gtk::accessible::Property::Label(&label)]);
            remove.connect_clicked({
                let (id, removed) = (folder.id.clone(), self.removed.clone());
                move |_| {
                    let callback = removed.borrow().clone();
                    if let Some(callback) = callback {
                        callback(id.clone());
                    }
                }
            });
            row.add_suffix(&remove);
            self.group.add(&row);
            self.rows.borrow_mut().push((row, remove));
        }
        self.group.add(&self.add);
    }
}
