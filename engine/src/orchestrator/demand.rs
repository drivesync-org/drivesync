//! Transient, account-scoped scheduling hints. They never authorize an effect.
use crate::models::ItemId;
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

/// Callers waiting for one item, and whether the user gave that item up.
#[derive(Default)]
struct Entry {
    callers: usize,
    cancelled: Arc<AtomicBool>,
}
#[derive(Default)]
pub(crate) struct Demands {
    entries: Mutex<BTreeMap<ItemId, Entry>>,
    changed: tokio::sync::Notify,
}
impl Demands {
    pub(crate) fn register(self: &Arc<Self>, item: ItemId) -> Demand {
        let cancelled = {
            let mut entries = self.entries.lock().unwrap();
            let entry = entries.entry(item.clone()).or_default();
            entry.callers += 1;
            entry.cancelled.clone()
        };
        self.changed.notify_one();
        Demand {
            demands: self.clone(),
            item,
            cancelled,
        }
    }
    /// Ends the hint of every current caller. A later request starts a new one.
    pub(crate) fn cancel(&self, item: &ItemId) {
        if let Some(entry) = self.entries.lock().unwrap().remove(item) {
            entry.cancelled.store(true, Ordering::Release);
        }
    }
    pub(super) fn pending(&self) -> bool {
        !self.entries.lock().unwrap().is_empty()
    }
    pub(super) async fn changed(&self) {
        self.changed.notified().await;
    }
    pub(crate) fn contains(&self, item: Option<&ItemId>) -> bool {
        item.is_some_and(|item| self.entries.lock().unwrap().contains_key(item))
    }
}
/// Each admitted caller owns a hint until completion, including errors. Coalesced
/// callers cannot clear one another's hint. Durable work outlives this hint.
pub(crate) struct Demand {
    demands: Arc<Demands>,
    item: ItemId,
    cancelled: Arc<AtomicBool>,
}
impl Demand {
    pub(crate) fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}
impl Drop for Demand {
    fn drop(&mut self) {
        let mut entries = self.demands.entries.lock().unwrap();
        if let Some(entry) = entries
            .get_mut(&self.item)
            .filter(|entry| Arc::ptr_eq(&entry.cancelled, &self.cancelled))
        {
            entry.callers -= 1;
            if entry.callers == 0 {
                entries.remove(&self.item);
            }
        }
    }
}

/// At most three new demanded plans overtake eligible regular work. Continuing
/// reservations finish first and do not consume the new-plan fairness budget.
#[derive(Default)]
pub(super) struct Fairness {
    burst: usize,
}
impl Fairness {
    pub(super) fn select(
        &mut self,
        eligible: impl Iterator<Item = (usize, bool, bool)>,
    ) -> Option<usize> {
        let mut regular = None;
        let mut demand = None;
        for (index, continuing, requested) in eligible {
            if continuing {
                return Some(index);
            }
            if requested {
                demand.get_or_insert(index);
            } else {
                regular.get_or_insert(index);
            }
        }
        if let Some(index) = demand.filter(|_| self.burst < 3 || regular.is_none()) {
            self.burst = (self.burst + 1).min(3);
            Some(index)
        } else {
            if regular.is_some() {
                self.burst = 0;
            }
            regular
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coalesced_hints_are_scoped_and_retired() {
        let demands = Arc::new(Demands::default());
        let item = ItemId("item".into());
        let first = demands.register(item.clone());
        let second = demands.register(item.clone());
        drop(first);
        assert!(demands.contains(Some(&item)));
        assert!(!Demands::default().contains(Some(&item)));
        drop(second);
        assert!(!demands.contains(Some(&item)));
    }
    #[test]
    fn cancelling_ends_current_hints_without_touching_a_later_request() {
        let demands = Arc::new(Demands::default());
        let item = ItemId("item".into());
        let first = demands.register(item.clone());
        let second = demands.register(item.clone());
        demands.cancel(&item);
        assert!(first.cancelled() && second.cancelled());
        assert!(!demands.contains(Some(&item)));
        let later = demands.register(item.clone());
        drop((first, second));
        assert!(!later.cancelled());
        assert!(demands.contains(Some(&item)));
    }
    #[test]
    fn continuous_demand_leaves_every_fourth_admission_to_regular_work() {
        let mut fairness = Fairness::default();
        for _ in 0..20 {
            for expected in [1, 1, 1, 0] {
                assert_eq!(
                    fairness.select([(0, false, false), (1, false, true)].into_iter()),
                    Some(expected)
                );
            }
        }
        assert_eq!(
            fairness.select([(0, false, true), (1, true, false)].into_iter()),
            Some(1)
        );
    }
}
