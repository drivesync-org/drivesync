//! Choice between one synchronized folder and folders selected one by one.
use adw::{gtk, prelude::*};
use gettextrs::gettext;
use std::{cell::Cell, rc::Rc};

pub(in crate::ui::setup) struct ModePage {
    root: gtk::Box,
    single: ModeChoice,
    selected: ModeChoice,
    /// Set while the page repeats what the state already says.
    updating: Rc<Cell<bool>>,
}

/// A card that shows what each way of synchronizing leaves on the computer.
struct ModeChoice {
    root: gtk::Box,
    choice: gtk::CheckButton,
}

impl ModeChoice {
    fn new(name: &str, title: &str, description: &str, tree: &[(i32, &str, bool)]) -> Self {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .css_classes(["card", "activatable", "setup-mode"])
            .build();
        root.set_widget_name(&format!("setup-mode-{name}"));
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let label = gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .css_classes(["title-4"])
            .build();
        let choice = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .build();
        choice.set_widget_name(&format!("setup-mode-{name}-choice"));
        choice.update_property(&[
            gtk::accessible::Property::Label(title),
            gtk::accessible::Property::Description(description),
        ]);
        heading.append(&label);
        heading.append(&choice);
        root.append(&heading);
        root.append(
            &gtk::Label::builder()
                .label(description)
                .xalign(0.0)
                .yalign(0.0)
                .wrap(true)
                .vexpand(true)
                .width_chars(24)
                .max_width_chars(34)
                .build(),
        );
        let example = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .css_classes(["setup-mode-example"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        for (depth, folder, synchronized) in tree {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.set_margin_start(depth * 20);
            row.append(&gtk::Image::from_icon_name("folder-symbolic"));
            row.append(
                &gtk::Label::builder()
                    .label(*folder)
                    .xalign(0.0)
                    .hexpand(true)
                    .build(),
            );
            if *synchronized {
                let mark = gtk::Image::from_icon_name("emblem-synchronizing-symbolic");
                mark.add_css_class("accent");
                row.append(&mark);
            }
            example.append(&row);
        }
        root.append(&example);
        let click = gtk::GestureClick::new();
        click.connect_released({
            let choice = choice.downgrade();
            move |_, _, _, _| {
                if let Some(choice) = choice.upgrade().filter(|choice| choice.is_sensitive()) {
                    choice.set_active(true);
                }
            }
        });
        root.add_controller(click);
        choice.connect_toggled({
            let root = root.downgrade();
            move |choice| {
                if let Some(root) = root.upgrade() {
                    if choice.is_active() {
                        root.add_css_class("setup-mode-active");
                    } else {
                        root.remove_css_class("setup-mode-active");
                    }
                }
            }
        });
        Self { root, choice }
    }
}

impl ModePage {
    pub(crate) fn new() -> Self {
        let root = super::content();
        root.set_widget_name("setup-mode-page");
        let icon = crate::ui::components::application_icon(112);
        let header = super::PageHeader::new(
            "mode",
            &icon,
            &gettext("How do you want to synchronize?"),
            &gettext("Choose how the folders of this account are kept on this computer."),
        );
        root.append(header.widget());
        let account = gettext("Account");
        let (photos, projects) = (gettext("Photos"), gettext("Projects"));
        let single = ModeChoice::new(
            "single",
            &gettext("Single folder"),
            &gettext("Synchronizes the whole account or one of its folders."),
            &[
                (0, "DriveSync", false),
                (1, &account, true),
                (2, &photos, false),
                (2, &projects, false),
            ],
        );
        let selected = ModeChoice::new(
            "selected",
            &gettext("Selected folders"),
            &gettext(
                "You choose several folders of the account, and each one synchronizes separately.",
            ),
            &[
                (0, "DriveSync", false),
                (1, &account, false),
                (2, &photos, true),
                (2, &projects, true),
            ],
        );
        selected.choice.set_group(Some(&single.choice));
        let cards = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(1)
            .max_children_per_line(2)
            .column_spacing(12)
            .row_spacing(12)
            .build();
        for choice in [&single, &selected] {
            let child = gtk::FlowBoxChild::builder()
                .child(&choice.root)
                .focusable(false)
                .build();
            cards.insert(&child, -1);
        }
        root.append(&cards);
        root.append(
            &gtk::Label::builder()
                .label(gettext(
                    "To change this later, disconnect the account and add it again with an empty folder.",
                ))
                .wrap(true)
                .justify(gtk::Justification::Center)
                .css_classes(["dim-label"])
                .build(),
        );
        Self {
            root,
            single,
            selected,
            updating: Rc::default(),
        }
    }
    pub(crate) fn widget(&self) -> &impl IsA<gtk::Widget> {
        &self.root
    }
    pub(crate) fn update(&self, selected: bool, enabled: bool) {
        let active = if selected {
            &self.selected
        } else {
            &self.single
        };
        if !active.choice.is_active() {
            self.updating.set(true);
            active.choice.set_active(true);
            self.updating.set(false);
        }
        for choice in [&self.single, &self.selected] {
            choice.choice.set_sensitive(enabled);
        }
    }
    /// Reports whether folders are selected one by one.
    pub(crate) fn on_changed(&self, callback: impl Fn(bool) + 'static) {
        let updating = self.updating.clone();
        self.selected.choice.connect_toggled(move |choice| {
            if !updating.get() {
                callback(choice.is_active());
            }
        });
    }
}
