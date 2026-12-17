//! Joins only current observations already correlated to the same persisted ItemId.
use super::*;
use crate::models::ItemId;
use std::collections::{BTreeMap, VecDeque};

/// Most heap the joined items may hold at once, estimated from their sizes. Past it the
/// oldest items are evicted, so memory stays bounded by bytes whatever the scope's size or
/// its items' name and path lengths, and a large scope never loses every recent
/// counterpart at the same time.
const BUDGET: usize = 16 * 1024 * 1024;

pub(super) struct Cache {
    budget: usize,
    /// Estimated heap held by `items` and `order`; see [`Pair::bytes`].
    bytes: usize,
    items: BTreeMap<ItemId, Pair>,
    /// Insertion order of `items`, oldest first; holds each key exactly once.
    order: VecDeque<ItemId>,
}
impl Default for Cache {
    fn default() -> Self {
        Self {
            budget: BUDGET,
            bytes: 0,
            items: BTreeMap::new(),
            order: VecDeque::new(),
        }
    }
}
#[derive(Default)]
struct Pair {
    local: Option<(LocalState, ObservationCoverage)>,
    remote: Option<(RemoteState, ObservationCoverage)>,
}
impl Pair {
    /// Estimated heap for one entry: its node with the key, the key's copy in `order`,
    /// and the strings and vectors its states own. Allocator rounding and tree
    /// balance are not counted, so the estimate errs low by a constant factor only.
    fn bytes(&self, id: &ItemId) -> usize {
        std::mem::size_of::<(ItemId, Pair)>()
            + std::mem::size_of::<ItemId>()
            + 2 * id.0.capacity()
            + self
                .local
                .as_ref()
                .map_or(0, |(local, _)| local_heap(local))
            + self
                .remote
                .as_ref()
                .map_or(0, |(remote, _)| remote_heap(remote))
    }
}
fn known<T>(evidence: &Evidence<T>, size: impl Fn(&T) -> usize) -> usize {
    match evidence {
        Evidence::Known(value) => size(value),
        _ => 0,
    }
}
fn path_heap(path: &std::path::PathBuf) -> usize {
    path.capacity()
}
fn checksum_heap(checksum: &crate::models::Checksum) -> usize {
    checksum.algorithm.capacity() + checksum.value.capacity()
}
fn local_heap(local: &LocalState) -> usize {
    local.path.as_ref().map_or(0, path_heap)
        + known(&local.name, String::capacity)
        + known(&local.parent, path_heap)
        + known(&local.checksum, checksum_heap)
}
fn remote_heap(remote: &RemoteState) -> usize {
    remote.id.as_ref().map_or(0, |id| id.0.capacity())
        + known(&remote.name, String::capacity)
        + known(&remote.parents, |parents| {
            parents.capacity() * std::mem::size_of::<crate::models::RemoteId>()
                + parents.iter().map(|id| id.0.capacity()).sum::<usize>()
        })
        + known(&remote.mime_type, String::capacity)
        + known(&remote.checksum, checksum_heap)
}
impl Cache {
    pub(super) fn consolidate(&mut self, file: &mut File) {
        let Some(id) = &file.identity.item_id else {
            return;
        };
        if file.inventory_lookup != InventoryLookupStatus::Found {
            return;
        }
        let pair = match self.items.get_mut(id) {
            Some(pair) => {
                self.bytes -= pair.bytes(id);
                pair
            }
            None => {
                self.order.push_back(id.clone());
                self.items.entry(id.clone()).or_default()
            }
        };
        // Each producer delivers serially. UTC wall-clock corrections are not sequence numbers.
        if file.observations.latest_origin == ObservationOrigin::Remote {
            pair.remote = Some((file.remote.clone(), file.observations.remote_coverage));
        } else {
            pair.local = Some((file.local.clone(), file.observations.local_coverage));
        }
        self.bytes += pair.bytes(id);
        // Eviction invalidates the evicted counterparts only; complete scope rounds
        // re-enumerate all records. The item just joined is never evicted here.
        while self.bytes > self.budget && self.items.len() > 1 {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if &oldest == id {
                self.order.push_back(oldest);
                continue;
            }
            if let Some(evicted) = self.items.remove(&oldest) {
                self.bytes -= evicted.bytes(&oldest);
            }
        }
        let Some(pair) = self.items.get(id) else {
            return;
        };
        if let Some((local, coverage)) = &pair.local {
            file.local = local.clone();
            file.observations.local_coverage = *coverage;
        }
        if let Some((remote, coverage)) = &pair.remote {
            if remote.id == file.identity.remote_id {
                file.remote = remote.clone();
                file.observations.remote_coverage = *coverage;
            }
        }
        file.environment.local_root_available =
            matches!(file.local.state, FileState::Present | FileState::Absent);
        file.environment.remote_available = matches!(
            file.remote.state,
            FileState::Present | FileState::Absent | FileState::OutsideScope
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{context, local_observation};
    use super::*;
    #[test]
    fn eviction_requires_fresh_counterparts_and_never_discards_persisted_identity() {
        let (context, directory) = context();
        let mut local = context
            .build(Observation::Local {
                source: LocalObservationSource::Scanner,
                data: local_observation(),
            })
            .unwrap();
        local.inventory_lookup = InventoryLookupStatus::Found;
        local.identity.item_id = Some(ItemId("a".into()));
        local.identity.remote_id = Some(crate::models::RemoteId("remote".into()));
        let mut cache = Cache {
            budget: 1,
            ..Default::default()
        };
        cache.consolidate(&mut local);
        let mut other = local.clone();
        other.identity.item_id = Some(ItemId("b".into()));
        cache.consolidate(&mut other);
        let mut remote = local.clone();
        remote.observations.latest_origin = ObservationOrigin::Remote;
        remote.local = unknown_local_state();
        remote.remote.state = FileState::Present;
        remote.remote.id = local.identity.remote_id.clone();
        cache.consolidate(&mut remote);
        assert_eq!(remote.local.state, FileState::Unknown);
        assert_eq!(remote.identity.item_id, local.identity.item_id);
        cache.consolidate(&mut local);
        assert_eq!(local.remote.state, FileState::Present);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn eviction_drops_the_oldest_items_past_the_byte_budget() {
        let (context, directory) = context();
        let mut file = context
            .build(Observation::Local {
                source: LocalObservationSource::Scanner,
                data: local_observation(),
            })
            .unwrap();
        file.inventory_lookup = InventoryLookupStatus::Found;
        file.identity.item_id = Some(ItemId("a".into()));
        let mut probe = Cache::default();
        probe.consolidate(&mut file);
        let one = probe.bytes;
        assert!(one > 0);
        let mut cache = Cache {
            budget: 2 * one,
            ..Default::default()
        };
        for key in ["a", "b", "a", "c", "c"] {
            file.identity.item_id = Some(ItemId(key.into()));
            cache.consolidate(&mut file);
            assert_eq!(cache.order.len(), cache.items.len());
            assert!(cache.bytes <= cache.budget);
            let total: usize = cache.items.iter().map(|(id, pair)| pair.bytes(id)).sum();
            assert_eq!(cache.bytes, total);
        }
        assert!(!cache.items.contains_key(&ItemId("a".into())));
        assert!(cache.items.contains_key(&ItemId("b".into())));
        assert!(cache.items.contains_key(&ItemId("c".into())));
        // A longer path costs more of the budget, so fewer such items fit.
        let mut long = file.clone();
        long.local.path = Some(std::path::PathBuf::from("x".repeat(4 * one)));
        long.identity.item_id = Some(ItemId("d".into()));
        cache.consolidate(&mut long);
        assert_eq!(cache.items.len(), 1);
        assert!(cache.items.contains_key(&ItemId("d".into())));
        std::fs::remove_dir_all(directory).unwrap();
    }
}
