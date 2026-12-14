//! Incremental presentation of the current file operation.
mod row;

use crate::ui::dashboard::presentation::operations::{Operation, OperationData, OperationId};
use adw::{gtk, prelude::*};
use drivesync_engine::sync_view::InitialProgress;
use gettextrs::gettext;
pub(in crate::ui::dashboard) use row::SyncOperationRow;
use std::{cell::RefCell, rc::Rc};

fn present<K: Eq>(
    list: &gtk::ListBox,
    state: &gtk::Label,
    current: &mut Option<(K, SyncOperationRow)>,
    data: Option<(K, OperationData)>,
) {
    let Some((id, data)) = data else {
        if let Some((_, row)) = current.take() {
            list.remove(&row.widget);
        }
        list.set_visible(false);
        state.set_visible(true);
        state.set_label(&gettext("No operations at the moment."));
        return;
    };
    let same = current
        .as_ref()
        .is_some_and(|(current_id, _)| current_id == &id);
    if same {
        if let Some((_, row)) = current.as_ref() {
            row.update(&data);
        }
    } else {
        if let Some((_, row)) = current.take() {
            list.remove(&row.widget);
        }
        let row = SyncOperationRow::new();
        row.update(&data);
        list.insert(&row.widget, 0);
        *current = Some((id, row));
    }
    list.set_visible(true);
    state.set_visible(false);
}

/// A demand-driven presentation of one current operation.
#[derive(Clone)]
pub(in crate::ui::dashboard) struct SyncOperationsGroup {
    pub(in crate::ui::dashboard) widget: adw::PreferencesGroup,
    list: gtk::ListBox,
    state: gtk::Label,
    initial: adw::ActionRow,
    initial_bar: gtk::ProgressBar,
    current: Rc<RefCell<Option<(OperationId, SyncOperationRow)>>>,
}
impl SyncOperationsGroup {
    pub(in crate::ui::dashboard) fn new() -> Self {
        let widget = adw::PreferencesGroup::builder()
            .title(gettext("Synchronization operations"))
            .build();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .visible(false)
            .build();
        let state = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .label(gettext("No operations at the moment."))
            .css_classes(["dim-label"])
            .build();
        let initial = adw::ActionRow::builder()
            .use_markup(false)
            .title(gettext("First synchronization"))
            .subtitle_lines(2)
            .visible(false)
            .build();
        initial.add_prefix(&gtk::Image::from_icon_name("view-refresh-symbolic"));
        let initial_bar = gtk::ProgressBar::builder()
            .valign(gtk::Align::Center)
            .width_request(96)
            .build();
        initial.add_suffix(&initial_bar);
        let initial_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .margin_bottom(12)
            .build();
        initial_list.append(&initial);
        initial
            .bind_property("visible", &initial_list, "visible")
            .sync_create()
            .build();
        widget.add(&initial_list);
        widget.add(&list);
        widget.add(&state);
        Self {
            widget,
            list,
            state,
            initial,
            initial_bar,
            current: Rc::default(),
        }
    }
    /// Shows how many items the first pass over Drive still has to check.
    pub(in crate::ui::dashboard) fn set_initial(&self, progress: Option<InitialProgress>) {
        let Some(progress) = progress.filter(|p| p.total > 0) else {
            self.initial.set_visible(false);
            return;
        };
        let text = initial_progress(progress);
        self.initial.set_subtitle(&text);
        self.initial.set_tooltip_text(Some(&text));
        let fraction = progress.assessed.min(progress.total) as f64 / progress.total as f64;
        self.initial_bar.set_fraction(fraction);
        self.initial_bar.set_visible(progress.listing_complete);
        self.initial_bar
            .update_property(&[gtk::accessible::Property::Label(&text)]);
        self.initial.set_visible(true);
    }
    /// Display only the first supplied operation; an empty snapshot clears the row.
    /// The caller owns selection and ordering; matching identities reuse the row.
    pub(in crate::ui::dashboard) fn update(&self, data: Vec<Operation>) {
        let mut current = self.current.borrow_mut();
        present(
            &self.list,
            &self.state,
            &mut current,
            data.into_iter().next().map(|item| (item.id, item.data)),
        );
    }
    pub(in crate::ui::dashboard) fn clear(&self) {
        self.update(Vec::new());
    }
    #[cfg(test)]
    pub(in crate::ui::dashboard) fn contains_item(&self, name: &str) -> bool {
        self.current
            .borrow()
            .as_ref()
            .is_some_and(|(_, row)| row.item_text() == name)
    }
}

/// Items the first synchronization pass still has to check. While Drive is still
/// being listed the total can grow, so it is presented as a lower bound.
pub(in crate::ui::dashboard) fn initial_progress(progress: InitialProgress) -> String {
    use crate::ui::dashboard::presentation::operations::format::number;
    let assessed = progress.assessed.min(progress.total);
    let remaining = progress.total - assessed;
    let n = u32::try_from(remaining).unwrap_or(u32::MAX);
    let text = if progress.listing_complete {
        gettextrs::ngettext(
            "{remaining} of {total} item left to check",
            "{remaining} of {total} items left to check",
            n,
        )
    } else {
        gettextrs::ngettext(
            "{remaining} of {total} item found so far left to check; still listing Drive",
            "{remaining} of {total} items found so far left to check; still listing Drive",
            n,
        )
    };
    text.replace("{remaining}", &number(remaining))
        .replace("{total}", &number(progress.total))
}

#[cfg(test)]
mod tests;
