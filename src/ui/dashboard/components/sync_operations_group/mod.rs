//! Incremental presentation of concurrent synchronization operations.
mod row;

use crate::ui::dashboard::presentation::operations::{Operation, OperationData, OperationId};
use adw::{gtk, prelude::*};
use gettextrs::gettext;
pub(in crate::ui::dashboard) use row::SyncOperationRow;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    hash::Hash,
    rc::Rc,
};

fn present<K: Eq + Hash>(
    list: &gtk::ListBox,
    state: &gtk::Label,
    current: &mut HashMap<K, SyncOperationRow>,
    data: Vec<(K, OperationData)>,
) {
    let active: HashSet<_> = data.iter().map(|(id, _)| id).collect();
    current.retain(|id, row| {
        if active.contains(id) {
            return true;
        }
        list.remove(&row.widget);
        false
    });
    for (id, data) in data {
        let row = current.entry(id).or_insert_with(|| {
            let row = SyncOperationRow::new();
            list.append(&row.widget);
            row
        });
        row.update(&data);
    }
    list.set_visible(!current.is_empty());
    state.set_visible(current.is_empty());
}

#[derive(Clone)]
pub(in crate::ui::dashboard) struct SyncOperationsGroup {
    pub(in crate::ui::dashboard) widget: adw::PreferencesGroup,
    list: gtk::ListBox,
    state: gtk::Label,
    current: Rc<RefCell<HashMap<OperationId, SyncOperationRow>>>,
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
        widget.add(&list);
        widget.add(&state);
        Self {
            widget,
            list,
            state,
            current: Rc::default(),
        }
    }
    /// Retain surviving rows in place and append newly observed operations.
    pub(in crate::ui::dashboard) fn update(&self, data: Vec<Operation>) {
        let mut current = self.current.borrow_mut();
        present(
            &self.list,
            &self.state,
            &mut current,
            data.into_iter().map(|item| (item.id, item.data)).collect(),
        );
    }
    pub(in crate::ui::dashboard) fn clear(&self) {
        self.update(Vec::new());
    }
    #[cfg(test)]
    pub(in crate::ui::dashboard) fn contains_item(&self, name: &str) -> bool {
        self.current
            .borrow()
            .values()
            .any(|row| row.item_text() == name)
    }
}

#[cfg(test)]
mod tests;
