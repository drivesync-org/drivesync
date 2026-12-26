use super::components;
use crate::services::service_name::named;
use adw::{gtk, prelude::*};
use drivesync_engine::{conflicts::ConflictVersion, ProviderId};
use gettextrs::gettext;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui::dashboard) struct ConflictView {
    pub(in crate::ui::dashboard) id: String,
    pub(in crate::ui::dashboard) revision: u64,
    pub(in crate::ui::dashboard) name: String,
    pub(in crate::ui::dashboard) account: String,
    pub(in crate::ui::dashboard) local: ConflictVersion,
    pub(in crate::ui::dashboard) remote: ConflictVersion,
    pub(in crate::ui::dashboard) differences: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui::dashboard) enum ConflictResolverState {
    Loading,
    Reviewing,
    Confirming,
    Submitting,
    Applying,
    Resolved,
    Stale,
    Failed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui::dashboard) enum ConflictChoice {
    KeepLocal,
    KeepRemote,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui::dashboard) struct ConflictChoiceRequest {
    pub(in crate::ui::dashboard) id: String,
    pub(in crate::ui::dashboard) revision: u64,
    pub(in crate::ui::dashboard) choice: ConflictChoice,
}
type ChoiceCallback = Rc<RefCell<Option<Box<dyn Fn(ConflictChoiceRequest)>>>>;
fn recovery() -> String {
    gettext("Original contents are preserved in recovery copies before replacement.")
}
#[derive(Clone)]
/// Revision-bound, explicitly confirmed choice; submission never implies resolution.
pub(in crate::ui::dashboard) struct ConflictResolver {
    pub(in crate::ui::dashboard) window: gtk::Window,
    text: gtk::Label,
    icon: gtk::Image,
    path: gtk::Label,
    account: gtk::Label,
    reason: gtk::Label,
    titles: [String; 2],
    local_card: components::VersionCard,
    remote_card: components::VersionCard,
    details: gtk::Label,
    technical: gtk::Expander,
    result: gtk::Label,
    feedback: gtk::Label,
    spinner: adw::Spinner,
    pub(in crate::ui::dashboard) local: gtk::CheckButton,
    pub(in crate::ui::dashboard) remote: gtk::CheckButton,
    pub(in crate::ui::dashboard) confirm: gtk::Button,
    pub(in crate::ui::dashboard) later: gtk::Button,
    conflict: Rc<RefCell<Option<(String, u64)>>>,
    /// The choice that deletes the file on both sides, where one side already did.
    deletion: Rc<Cell<Option<ConflictChoice>>>,
    state: Rc<RefCell<ConflictResolverState>>,
    choice: Rc<RefCell<Option<ConflictChoice>>>,
    callback: ChoiceCallback,
}
impl ConflictResolver {
    pub(in crate::ui::dashboard) fn new(provider: &ProviderId) -> Self {
        let window = gtk::Window::builder()
            .modal(true)
            .default_width(960)
            .default_height(760)
            .title(gettext("Synchronization conflicts"))
            .build();
        components::install_style(&window);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 24);
        body.set_margin_top(24);
        body.set_margin_bottom(24);
        body.set_margin_start(18);
        body.set_margin_end(18);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        let icon = gtk::Image::from_icon_name("text-x-generic-symbolic");
        icon.set_pixel_size(48);
        icon.set_valign(gtk::Align::Start);
        let titles = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let text = components::text("");
        text.add_css_class("title-2");
        text.set_selectable(true);
        let path = components::text("");
        path.set_selectable(true);
        path.add_css_class("dim-label");
        let filename_attributes = gtk::pango::AttrList::new();
        filename_attributes.insert(gtk::pango::AttrInt::new_insert_hyphens(false));
        text.set_attributes(Some(&filename_attributes));
        path.set_attributes(Some(&filename_attributes));
        let account = components::text("");
        account.add_css_class("dim-label");
        for label in [&text, &path, &account] {
            titles.append(label);
        }
        header.append(&icon);
        header.append(&titles);
        body.append(&header);

        let question = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let heading = components::text(&gettext("Which version do you want to keep?"));
        heading.add_css_class("heading");
        question.append(&heading);
        let reason = components::text("");
        reason.add_css_class("dim-label");
        question.append(&reason);
        body.append(&question);

        let local_title = gettext("On this computer");
        let remote_title = named(gettext("Google Drive"), provider);
        let local_card = components::VersionCard::new(
            &local_title,
            "computer-symbolic",
            &gettext("Keep the version on this computer"),
            None,
        );
        let remote_card = components::VersionCard::new(
            &remote_title,
            "folder-remote-symbolic",
            &named(gettext("Keep the Google Drive version"), provider),
            Some(&local_card.choice),
        );
        let comparison = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .min_children_per_line(1)
            .max_children_per_line(2)
            .column_spacing(12)
            .row_spacing(12)
            .homogeneous(true)
            .css_classes(["conflict-versions"])
            .build();
        for version in [&local_card, &remote_card] {
            version.card.set_size_request(300, -1);
            let child = gtk::FlowBoxChild::builder()
                .child(&version.card)
                .focusable(false)
                .build();
            comparison.insert(&child, -1);
        }
        body.append(&comparison);

        let result = components::text("");
        body.append(&result);
        let progress = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let spinner = adw::Spinner::new();
        let feedback = components::text("");
        progress.append(&spinner);
        progress.append(&feedback);
        feedback
            .bind_property("visible", &progress, "visible")
            .sync_create()
            .build();
        body.append(&progress);

        let confirm = gtk::Button::with_label(&gettext("Resolve conflict"));
        confirm.add_css_class("suggested-action");
        let later = gtk::Button::with_label(&gettext("Cancel"));
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        buttons.set_halign(gtk::Align::End);
        buttons.append(&later);
        buttons.append(&confirm);
        body.append(&buttons);

        let details = components::text("");
        details.set_selectable(true);
        details.add_css_class("dim-label");
        let technical = gtk::Expander::new(Some(&gettext("Technical details")));
        technical.set_child(Some(&details));
        body.append(&technical);

        let clamp = adw::Clamp::builder()
            .maximum_size(800)
            .tightening_threshold(800)
            .child(&body)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&clamp)
            .build();
        window.set_child(Some(&scroll));
        let local = local_card.choice.clone();
        let remote = remote_card.choice.clone();
        gtk::prelude::GtkWindowExt::set_focus(&window, Some(&later));
        let value = Self {
            window,
            text,
            icon,
            path,
            account,
            reason,
            titles: [local_title, remote_title],
            local_card,
            remote_card,
            details,
            technical,
            result,
            feedback,
            spinner,
            local,
            remote,
            confirm,
            later,
            conflict: Rc::default(),
            deletion: Rc::default(),
            state: Rc::new(RefCell::new(ConflictResolverState::Loading)),
            choice: Rc::default(),
            callback: Rc::default(),
        };
        for (button, choice) in [
            (&value.local, ConflictChoice::KeepLocal),
            (&value.remote, ConflictChoice::KeepRemote),
        ] {
            let provider = provider.clone();
            let state = value.state.clone();
            let selected = value.choice.clone();
            let deletion = value.deletion.clone();
            let confirm = value.confirm.downgrade();
            let result = value.result.downgrade();
            button.connect_toggled(move |button| {
                if button.is_active()
                    && matches!(
                        *state.borrow(),
                        ConflictResolverState::Reviewing | ConflictResolverState::Confirming
                    )
                {
                    *selected.borrow_mut() = Some(choice);
                    *state.borrow_mut() = ConflictResolverState::Confirming;
                    if let Some(deletion) = deletion.get() {
                        let (text, action) = if choice == deletion {
                            (
                                gettext("The copy that is left will be moved to the trash."),
                                gettext("Move to trash"),
                            )
                        } else {
                            (
                                gettext("The file will return to where it was deleted."),
                                gettext("Restore file"),
                            )
                        };
                        if let (Some(result), Some(confirm)) = (result.upgrade(), confirm.upgrade())
                        {
                            result.set_label(&text);
                            confirm.set_label(&action);
                            confirm.set_sensitive(true);
                        }
                        return;
                    }
                    if let Some(result) = result.upgrade() {
                        let replaced = named(gettext(match choice {
                            ConflictChoice::KeepLocal => {
                                "The copy on this computer will replace the copy on Google Drive."
                            }
                            ConflictChoice::KeepRemote => {
                                "The copy on Google Drive will replace the copy on this computer."
                            }
                        }), &provider);
                        result.set_label(&format!("{replaced} {}", recovery()));
                    }
                    if let Some(confirm) = confirm.upgrade() {
                        confirm.set_label(&named(
                            gettext(match choice {
                                ConflictChoice::KeepLocal => "Replace Google Drive copy",
                                ConflictChoice::KeepRemote => "Replace copy on this computer",
                            }),
                            &provider,
                        ));
                        confirm.set_sensitive(true);
                    }
                }
            });
        }
        value.confirm.connect_clicked({
            let state = value.state.clone();
            let selected = value.choice.clone();
            let conflict = value.conflict.clone();
            let callback = value.callback.clone();
            let local = value.local.downgrade();
            let remote = value.remote.downgrade();
            let feedback = value.feedback.downgrade();
            let spinner = value.spinner.downgrade();
            let later = value.later.downgrade();
            move |confirm| {
                if *state.borrow() != ConflictResolverState::Confirming {
                    return;
                }
                let (Some((id, revision)), Some(choice)) =
                    (conflict.borrow().clone(), *selected.borrow())
                else {
                    return;
                };
                *state.borrow_mut() = ConflictResolverState::Submitting;
                confirm.set_sensitive(false);
                if let Some(later) = later.upgrade() {
                    later.set_sensitive(false);
                }
                for button in [local.upgrade(), remote.upgrade()].into_iter().flatten() {
                    button.set_sensitive(false);
                }
                if let Some(spinner) = spinner.upgrade() {
                    spinner.set_visible(true);
                }
                if let Some(feedback) = feedback.upgrade() {
                    feedback.set_label(&ConflictResolver::state_text(
                        ConflictResolverState::Submitting,
                    ));
                    feedback.set_visible(true);
                }
                if let Some(callback) = callback.borrow().as_ref() {
                    callback(ConflictChoiceRequest {
                        id,
                        revision,
                        choice,
                    });
                }
            }
        });
        value.set_state(ConflictResolverState::Loading);
        value
    }
    pub(in crate::ui::dashboard) fn set_conflict(&self, conflict: ConflictView) {
        let path = std::path::Path::new(&conflict.name);
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy();
        self.text.set_label(&name);
        let (content_type, _) = gtk::gio::content_type_guess(Some(path), None);
        self.icon
            .set_from_gicon(&gtk::gio::content_type_get_icon(&content_type));
        let directory = path.parent().unwrap_or_else(|| std::path::Path::new(""));
        self.path.set_label(&directory.to_string_lossy());
        self.path.set_visible(!directory.as_os_str().is_empty());
        self.text.set_tooltip_text(Some(&conflict.name));
        self.path.set_tooltip_text(Some(&conflict.name));
        self.account.set_label(&conflict.account);
        self.reason.set_label(&conflict.differences);
        self.local_card.set(&conflict.local, &conflict.remote);
        self.remote_card.set(&conflict.remote, &conflict.local);
        let details = [&conflict.local, &conflict.remote]
            .into_iter()
            .zip(&self.titles)
            .filter_map(|(version, title)| components::technical(title, version))
            .collect::<Vec<_>>();
        self.details.set_label(&details.join("\n\n"));
        self.technical.set_expanded(false);
        self.technical.set_visible(!details.is_empty());
        self.local.set_active(false);
        self.remote.set_active(false);
        self.deletion
            .set(match (conflict.local.deleted, conflict.remote.deleted) {
                (true, _) => Some(ConflictChoice::KeepLocal),
                (_, true) => Some(ConflictChoice::KeepRemote),
                _ => None,
            });
        self.result.set_label(&match self.deletion.get() {
            Some(_) => String::new(),
            None => recovery(),
        });
        self.confirm.set_label(&gettext("Resolve conflict"));
        *self.conflict.borrow_mut() = Some((conflict.id, conflict.revision));
        self.choice.borrow_mut().take();
        self.set_state(ConflictResolverState::Reviewing);
    }
    pub(in crate::ui::dashboard) fn set_state(&self, state: ConflictResolverState) {
        *self.state.borrow_mut() = state;
        self.spinner.set_visible(matches!(
            state,
            ConflictResolverState::Loading
                | ConflictResolverState::Submitting
                | ConflictResolverState::Applying
        ));
        self.local.set_sensitive(matches!(
            state,
            ConflictResolverState::Reviewing | ConflictResolverState::Confirming
        ));
        self.remote.set_sensitive(matches!(
            state,
            ConflictResolverState::Reviewing | ConflictResolverState::Confirming
        ));
        self.later.set_label(&gettext(
            if matches!(
                state,
                ConflictResolverState::Reviewing | ConflictResolverState::Confirming
            ) {
                "Cancel"
            } else {
                "Close"
            },
        ));
        self.later.set_sensitive(!matches!(
            state,
            ConflictResolverState::Submitting | ConflictResolverState::Applying
        ));
        self.confirm
            .set_sensitive(state == ConflictResolverState::Confirming);
        self.feedback.set_label(&Self::state_text(state));
        self.feedback.set_visible(!matches!(
            state,
            ConflictResolverState::Reviewing | ConflictResolverState::Confirming
        ));
    }
    pub(in crate::ui::dashboard) fn state_text(state: ConflictResolverState) -> String {
        gettext(match state {
            ConflictResolverState::Loading => "Loading conflicts…",
            ConflictResolverState::Reviewing => "Review versions",
            ConflictResolverState::Confirming => "Confirm choice",
            ConflictResolverState::Submitting => "Submitting choice…",
            ConflictResolverState::Applying => {
                "Choice recorded. Synchronization will recheck both copies."
            }
            ConflictResolverState::Resolved => "No unresolved conflicts.",
            ConflictResolverState::Stale => {
                "The file changed. Reopen conflicts to review its current versions."
            }
            ConflictResolverState::Failed => "Operation failed",
        })
    }
    #[cfg(test)]
    pub(in crate::ui::dashboard) fn state(&self) -> ConflictResolverState {
        *self.state.borrow()
    }
    pub(in crate::ui::dashboard) fn connect_choice(
        &self,
        callback: impl Fn(ConflictChoiceRequest) + 'static,
    ) {
        *self.callback.borrow_mut() = Some(Box::new(callback));
    }
    pub(in crate::ui::dashboard) fn connect_dismissed(&self, callback: impl Fn() + 'static) {
        self.window.connect_close_request(move |_| {
            callback();
            gtk::glib::Propagation::Proceed
        });
        let window = self.window.downgrade();
        self.later.connect_clicked(move |_| {
            if let Some(window) = window.upgrade() {
                window.close();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Requires an isolated GTK display"]
    fn conflict_choice_requires_confirmation_for_each_revision() {
        adw::init().unwrap();
        let dialog = ConflictResolver::new(&ProviderId("google".into()));
        let version = |size, modified_at: Option<i64>| ConflictVersion {
            size,
            modified_at: modified_at
                .map(|unix_millis| drivesync_engine::models::Timestamp { unix_millis }),
            checksum: None,
            provider_version: None,
            deleted: false,
        };
        dialog.set_conflict(ConflictView {
            id: "conflict-1".into(),
            revision: 7,
            name: format!(
                "Projetos/{}/{}.pdf",
                "CaminhoExtenso".repeat(10),
                "Relatório".repeat(12)
            ),
            account: "test@example.com".into(),
            local: version(Some(128_000), Some(1_765_190_520_000)),
            remote: version(Some(136_000), Some(1_765_191_900_000)),
            differences: "Conteúdo".into(),
        });
        let choices = std::rc::Rc::new(std::cell::Cell::new(0));
        dialog.connect_choice({
            let choices = choices.clone();
            move |request| {
                assert_eq!(request.revision, 7);
                assert_eq!(request.choice, ConflictChoice::KeepLocal);
                choices.set(choices.get() + 1);
            }
        });
        dialog.window.present();
        assert!(!dialog.confirm.is_sensitive());
        assert!(dialog.path.is_visible());
        assert!(!dialog.local_card.newest.is_visible());
        assert!(dialog.remote_card.newest.is_visible());
        dialog.remote.set_active(true);
        let remote_result = dialog.result.label();
        let remote_action = dialog.confirm.label();
        dialog.local.set_active(true);
        assert!(!dialog.remote.is_active());
        assert!(dialog.local_card.card.has_css_class("selected"));
        assert!(!dialog.remote_card.card.has_css_class("selected"));
        assert_ne!(dialog.result.label(), remote_result);
        assert_ne!(dialog.confirm.label(), remote_action);
        assert_eq!(choices.get(), 0, "selecting a version must not submit it");
        dialog.window.set_default_size(640, 760);
        gtk::glib::MainContext::default().block_on(gtk::glib::timeout_future(
            std::time::Duration::from_millis(200),
        ));
        let local_card = dialog
            .local_card
            .size
            .ancestor(gtk::FlowBoxChild::static_type())
            .unwrap();
        let remote_card = dialog
            .remote_card
            .size
            .ancestor(gtk::FlowBoxChild::static_type())
            .unwrap();
        assert!(
            remote_card.compute_bounds(&dialog.window).unwrap().y()
                > local_card.compute_bounds(&dialog.window).unwrap().y(),
            "narrow layouts must stack version cards"
        );
        dialog.window.set_default_size(960, 760);
        if let Ok(dir) = std::env::var("DRIVESYNC_UI_PREVIEW_DIR") {
            gtk::glib::MainContext::default().block_on(gtk::glib::timeout_future(
                std::time::Duration::from_millis(300),
            ));
            let child = dialog.window.child().unwrap();
            let snapshot = gtk::Snapshot::new();
            let shade = if adw::StyleManager::default().is_dark() {
                0.14
            } else {
                0.98
            };
            snapshot.append_color(
                &gtk::gdk::RGBA::new(shade, shade, shade, 1.0),
                &gtk::graphene::Rect::new(
                    0.0,
                    0.0,
                    dialog.window.width() as f32,
                    dialog.window.height() as f32,
                ),
            );
            dialog.window.snapshot_child(&child, &snapshot);
            let node = snapshot.to_node().unwrap();
            dialog
                .window
                .renderer()
                .unwrap()
                .render_texture(node, None)
                .save_to_png(format!("{dir}/conflict-review.png"))
                .unwrap();
        }
        dialog.local.set_active(true);
        assert_eq!(dialog.state(), ConflictResolverState::Confirming);
        dialog.confirm.emit_clicked();
        dialog.confirm.emit_clicked();
        assert_eq!(choices.get(), 1);
        assert_eq!(dialog.state(), ConflictResolverState::Submitting);
        assert!(dialog.spinner.property::<bool>("visible"));
        assert!(!dialog.later.is_sensitive());
        dialog.set_conflict(ConflictView {
            id: "conflict-1".into(),
            revision: 8,
            name: "Relatório".into(),
            account: "test@example.com".into(),
            local: version(Some(128_000), None),
            remote: version(Some(128_000), Some(1_765_191_900_000)),
            differences: "Conteúdo".into(),
        });
        assert!(!dialog.spinner.property::<bool>("visible"));
        assert!(!dialog.remote_card.newest.is_visible());
        assert!(dialog
            .local_card
            .modified
            .label()
            .contains(&gettext("Unavailable")));
        dialog.confirm.emit_clicked();
        assert_eq!(
            choices.get(),
            1,
            "a new revision requires another explicit review and confirmation"
        );

        for state in [
            ConflictResolverState::Applying,
            ConflictResolverState::Stale,
            ConflictResolverState::Failed,
            ConflictResolverState::Resolved,
        ] {
            dialog.set_state(state);
            assert_eq!(dialog.state(), state);
        }
        dialog.window.close();
    }
}
