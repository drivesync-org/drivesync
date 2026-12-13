//! Incremental presentation of concurrent synchronization operations.
mod row;

use crate::ui::dashboard::presentation::operations::{Operation, OperationData, OperationId};
use crate::ui::dashboard::subscription::SubscriptionTask;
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
    pending: Rc<RefCell<Option<Vec<Operation>>>>,
    refresh: Rc<SubscriptionTask>,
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
            pending: Rc::default(),
            refresh: Rc::default(),
        }
    }
    /// Show the initial operations immediately, then coalesce snapshots every 750 ms.
    /// Retain surviving rows in place; clearing cancels any pending snapshot.
    pub(in crate::ui::dashboard) fn update(&self, data: Vec<Operation>) {
        if self.current.borrow().is_empty() {
            self.render(data);
            return;
        }
        // Keep the newest snapshot without postponing the scheduled refresh.
        if self.pending.replace(Some(data)).is_some() {
            return;
        }
        let list = self.list.downgrade();
        let state = self.state.downgrade();
        let current = Rc::downgrade(&self.current);
        let pending = Rc::downgrade(&self.pending);
        self.refresh.set(gtk::glib::spawn_future_local(async move {
            gtk::glib::timeout_future(std::time::Duration::from_millis(750)).await;
            let (Some(list), Some(state), Some(current), Some(pending)) = (
                list.upgrade(),
                state.upgrade(),
                current.upgrade(),
                pending.upgrade(),
            ) else {
                return;
            };
            let data = pending.borrow_mut().take();
            if let Some(data) = data {
                present(
                    &list,
                    &state,
                    &mut current.borrow_mut(),
                    data.into_iter().map(|item| (item.id, item.data)).collect(),
                );
            }
        }));
    }
    fn render(&self, data: Vec<Operation>) {
        present(
            &self.list,
            &self.state,
            &mut self.current.borrow_mut(),
            data.into_iter().map(|item| (item.id, item.data)).collect(),
        );
    }
    pub(in crate::ui::dashboard) fn clear(&self) {
        self.refresh.abort();
        self.pending.borrow_mut().take();
        self.render(Vec::new());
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
