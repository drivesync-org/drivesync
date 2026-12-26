//! What the worker still has to see again, whatever changed in the scope.
//!
//! Sources deliver only the Files that a change can reach. The worker therefore names every item
//! whose last File did not settle: it waits, failed, is in conflict or came while something else
//! was running. Those come again with every round until their File needs nothing.
use super::{key, pending, preferences::Consent, DecisionStatus, ProcessingOutcome};
use crate::{
    detectors::{File, Members, Owed},
    synchronization::SynchronizationItem,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

/// Unsettled items past which every round delivers all Files.
const LIMIT: usize = 1024;

#[derive(Default)]
struct State {
    /// The round whose items were all assessed; `None` when everything has to be seen again.
    view: Option<u64>,
    items: BTreeMap<SynchronizationItem, SynchronizationItem>,
    /// More items are unsettled than `items` keeps.
    crowded: bool,
    /// Earlier conclusions were discarded and no round was asked for since.
    reopened: bool,
}

#[derive(Default)]
pub(crate) struct Ledger(Mutex<State>);

impl Ledger {
    /// What the next round has to include besides the Files that changed.
    pub(super) fn owed(&self, consent: &Consent) -> Owed {
        let mut state = self.0.lock().unwrap();
        if std::mem::take(&mut state.reopened) {
            return Owed::Everything;
        }
        match state.view {
            // A refused deletion reaches items whose own evidence stays the same.
            Some(view) if !state.crowded && !consent.refusing() => Owed::Items {
                view,
                items: state.items.values().cloned().collect(),
            },
            _ => Owed::Everything,
        }
    }

    pub(super) fn assessed(&self, file: &File, outcome: &ProcessingOutcome) {
        let item = SynchronizationItem {
            item_id: file.identity.item_id.clone(),
            remote_id: file.identity.remote_id.clone(),
            local_path: file.local.path.clone(),
            display_name: None,
        };
        let mut state = self.0.lock().unwrap();
        // An item registered since was owed by its remote item or its path. The path answers
        // for what is there, not for a record that kept it.
        let bare = SynchronizationItem {
            item_id: None,
            remote_id: None,
            local_path: None,
            display_name: None,
        };
        let present = file.local.state == crate::models::FileState::Present;
        for known in [
            item.item_id.clone().map(|id| SynchronizationItem {
                item_id: Some(id),
                ..bare.clone()
            }),
            item.remote_id.clone().map(|id| SynchronizationItem {
                remote_id: Some(id),
                ..bare.clone()
            }),
            (present || item.item_id.is_none()).then(|| SynchronizationItem {
                local_path: item.local_path.clone(),
                ..bare.clone()
            }),
        ]
        .into_iter()
        .flatten()
        {
            state.items.remove(&known);
        }
        if outcome.decision == DecisionStatus::NoOp && outcome.results.is_empty() {
            return;
        }
        if state.items.len() < LIMIT {
            state.items.insert(key(&item), item);
        } else {
            state.crowded = true;
        }
    }

    /// Every File of the round was assessed. Items that left the scope are owed no longer.
    pub(super) fn completed(&self, view: Option<u64>, members: &Members) {
        let mut state = self.0.lock().unwrap();
        let crowded = std::mem::take(&mut state.crowded);
        // A round from before the conclusions were discarded does not bring them back.
        state.view = view.filter(|_| !crowded && !state.reopened);
        state
            .items
            .retain(|_, item| pending::contains(members, item));
    }

    /// Nothing seen so far counts any longer.
    pub(super) fn reopen(&self) {
        let mut state = self.0.lock().unwrap();
        (state.view, state.reopened) = (None, true);
    }
}

pub(super) type Shared = Arc<Ledger>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        models::{FileState, ItemId, Path},
        orchestrator::{analyzer::tests::fixture, pending::tests::members},
    };

    fn at(path: &str, id: Option<&str>, state: FileState) -> File {
        let mut file = fixture();
        file.identity.item_id = id.map(|id| ItemId(id.into()));
        file.identity.remote_id = None;
        file.local.path = Some(Path::from(path));
        file.local.state = state;
        file
    }
    fn outcome(decision: DecisionStatus) -> ProcessingOutcome {
        ProcessingOutcome {
            decision,
            results: Vec::new(),
        }
    }
    fn owed(ledger: &Ledger) -> Option<Vec<Option<Path>>> {
        match ledger.owed(&Consent::default()) {
            Owed::Everything => None,
            Owed::Items { items, .. } => {
                Some(items.into_iter().map(|item| item.local_path).collect())
            }
        }
    }

    #[test]
    fn an_item_is_owed_until_its_file_settles_or_leaves_the_scope() {
        let ledger = Ledger::default();
        let there = [Path::from("new")];
        let all = members(there.clone(), []);
        let new = at("new", None, FileState::Present);
        assert_eq!(owed(&ledger), None);
        ledger.assessed(&new, &outcome(DecisionStatus::Defer));
        ledger.completed(Some(1), &all);
        assert_eq!(owed(&ledger), Some(vec![Some(there[0].clone())]));

        // A record that only kept the path says nothing about what is there now.
        let deleted = at("new", Some("old"), FileState::Absent);
        ledger.assessed(&deleted, &outcome(DecisionStatus::NoOp));
        assert_eq!(owed(&ledger), Some(vec![Some(there[0].clone())]));
        let registered = at("new", Some("item"), FileState::Present);
        ledger.assessed(&registered, &outcome(DecisionStatus::NoOp));
        assert_eq!(owed(&ledger), Some(Vec::new()));

        ledger.assessed(&new, &outcome(DecisionStatus::Defer));
        ledger.completed(Some(2), &members([], []));
        assert_eq!(owed(&ledger), Some(Vec::new()));
    }

    #[test]
    fn discarded_conclusions_ask_for_everything_once() {
        let ledger = Ledger::default();
        let none = members([], []);
        ledger.completed(Some(1), &none);
        assert_eq!(owed(&ledger), Some(Vec::new()));
        ledger.reopen();
        // This round was read before.
        ledger.completed(Some(2), &none);
        assert_eq!(owed(&ledger), None);
        ledger.completed(Some(3), &none);
        assert_eq!(owed(&ledger), Some(Vec::new()));
    }
}
