//! Item-keyed attention entries with identity and issue-kind indexes.
//!
//! The Orchestrator looks up, replaces and withdraws attention for one item at a time while it
//! processes every File of a round. A plain map answered "the entries for this item" by scanning
//! every entry, so a round over n waiting items cost O(n²). The indexes here answer it from the
//! item's own identifiers in O(log n) with exactly [`same_item`]'s semantics.
use super::{same_item, SynchronizationIssue, SynchronizationIssueKind, SynchronizationItem};
use crate::{
    models::{ItemId, Path, RemoteId},
    SynchronizationPending,
};
use std::collections::{btree_map, BTreeMap, BTreeSet};

/// An entry that belongs to one item and carries one issue.
pub(crate) trait ItemEntry {
    fn item(&self) -> &SynchronizationItem;
    fn kind(&self) -> SynchronizationIssueKind;
}
impl ItemEntry for SynchronizationPending {
    fn item(&self) -> &SynchronizationItem {
        &self.item
    }
    fn kind(&self) -> SynchronizationIssueKind {
        self.issue.kind
    }
}
impl ItemEntry for (SynchronizationItem, SynchronizationIssue) {
    fn item(&self) -> &SynchronizationItem {
        &self.0
    }
    fn kind(&self) -> SynchronizationIssueKind {
        self.1.kind
    }
}

/// Coarse issue category, enough to find entries of a given kind without a scan.
fn tag(kind: SynchronizationIssueKind) -> u8 {
    use SynchronizationIssueKind::*;
    match kind {
        Deferred => 0,
        DeferredFor(_) => 1,
        Conflict => 2,
        AdoptionRequired => 3,
        DeletionConfirmation => 4,
        DeletionDeclined => 5,
        Unsupported(_) => 6,
        InvalidInput => 7,
        OperationFailed => 8,
        PreconditionFailed => 9,
        RecoveryRequired => 10,
        WorkerFailed => 11,
        TrashRefused => 12,
        TrashRecoveryRequired => 13,
    }
}

type Index<K> = BTreeMap<K, BTreeSet<SynchronizationItem>>;

pub(crate) struct ItemMap<V> {
    entries: BTreeMap<SynchronizationItem, V>,
    item_ids: Index<ItemId>,
    remote_ids: Index<RemoteId>,
    paths: Index<Path>,
    kinds: Index<u8>,
}
impl<V> Default for ItemMap<V> {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
            item_ids: BTreeMap::new(),
            remote_ids: BTreeMap::new(),
            paths: BTreeMap::new(),
            kinds: BTreeMap::new(),
        }
    }
}
impl<V: Clone> Clone for ItemMap<V> {
    fn clone(&self) -> Self {
        Self {
            entries: self.entries.clone(),
            item_ids: self.item_ids.clone(),
            remote_ids: self.remote_ids.clone(),
            paths: self.paths.clone(),
            kinds: self.kinds.clone(),
        }
    }
}
impl<V: std::fmt::Debug> std::fmt::Debug for ItemMap<V> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.entries.fmt(formatter)
    }
}

fn link<K: Ord + Clone>(index: &mut Index<K>, value: Option<&K>, key: &SynchronizationItem) {
    if let Some(value) = value {
        index.entry(value.clone()).or_default().insert(key.clone());
    }
}
fn unlink<K: Ord>(index: &mut Index<K>, value: Option<&K>, key: &SynchronizationItem) {
    if let Some(value) = value {
        if let Some(keys) = index.get_mut(value) {
            keys.remove(key);
            if keys.is_empty() {
                index.remove(value);
            }
        }
    }
}

impl<V: ItemEntry> ItemMap<V> {
    fn index(&mut self, key: &SynchronizationItem, value: &V) {
        let item = value.item();
        link(&mut self.item_ids, item.item_id.as_ref(), key);
        link(&mut self.remote_ids, item.remote_id.as_ref(), key);
        link(&mut self.paths, item.local_path.as_ref(), key);
        link(&mut self.kinds, Some(&tag(value.kind())), key);
    }
    fn unindex(&mut self, key: &SynchronizationItem, value: &V) {
        let item = value.item();
        unlink(&mut self.item_ids, item.item_id.as_ref(), key);
        unlink(&mut self.remote_ids, item.remote_id.as_ref(), key);
        unlink(&mut self.paths, item.local_path.as_ref(), key);
        unlink(&mut self.kinds, Some(&tag(value.kind())), key);
    }

    pub(crate) fn insert(&mut self, key: SynchronizationItem, value: V) -> Option<V> {
        let previous = self.remove(&key);
        self.index(&key, &value);
        self.entries.insert(key, value);
        previous
    }
    pub(crate) fn remove(&mut self, key: &SynchronizationItem) -> Option<V> {
        let value = self.entries.remove(key)?;
        self.unindex(key, &value);
        Some(value)
    }
    /// Changes one entry in place; the indexes follow any change of its item or kind.
    pub(crate) fn update(&mut self, key: &SynchronizationItem, change: impl FnOnce(&mut V)) {
        if let Some(mut value) = self.remove(key) {
            change(&mut value);
            self.insert(key.clone(), value);
        }
    }
    pub(crate) fn get(&self, key: &SynchronizationItem) -> Option<&V> {
        self.entries.get(key)
    }
    pub(crate) fn contains_key(&self, key: &SynchronizationItem) -> bool {
        self.entries.contains_key(key)
    }
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub(crate) fn iter(&self) -> btree_map::Iter<'_, SynchronizationItem, V> {
        self.entries.iter()
    }
    pub(crate) fn keys(&self) -> btree_map::Keys<'_, SynchronizationItem, V> {
        self.entries.keys()
    }
    pub(crate) fn values(&self) -> btree_map::Values<'_, SynchronizationItem, V> {
        self.entries.values()
    }
    pub(crate) fn first_key_value(&self) -> Option<(&SynchronizationItem, &V)> {
        self.entries.first_key_value()
    }
    /// Keeps only the entries for which `keep` holds; a scan of every entry.
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&SynchronizationItem, &V) -> bool) {
        let dropped: Vec<_> = self
            .entries
            .iter()
            .filter(|(key, value)| !keep(key, value))
            .map(|(key, _)| key.clone())
            .collect();
        for key in dropped {
            self.remove(&key);
        }
    }

    /// Keys of the entries whose item is [`same_item`] as `item`, in key order.
    fn matching_keys(&self, item: &SynchronizationItem) -> BTreeSet<SynchronizationItem> {
        let mut candidates = BTreeSet::new();
        let mut gather = |keys: Option<&BTreeSet<SynchronizationItem>>| {
            candidates.extend(keys.into_iter().flatten().cloned());
        };
        if let Some(id) = &item.item_id {
            gather(self.item_ids.get(id));
        }
        if let Some(id) = &item.remote_id {
            gather(self.remote_ids.get(id));
        }
        if let Some(path) = &item.local_path {
            gather(self.paths.get(path));
        }
        // Every match shares at least one identifier with `item`; the candidates are then
        // checked with the exact rule, which also gives precedence to differing durable ids.
        candidates.retain(|key| same_item(self.entries[key].item(), item));
        candidates
    }
    /// Entries for the same item as `item`, in key order.
    pub(crate) fn matching<'a>(
        &'a self,
        item: &SynchronizationItem,
    ) -> impl Iterator<Item = &'a V> + 'a {
        self.matching_keys(item)
            .into_iter()
            .map(move |key| &self.entries[&key])
    }
    /// Removes the entries for the same item as `item` unless `keep` holds for them.
    pub(crate) fn retain_matching(
        &mut self,
        item: &SynchronizationItem,
        keep: impl Fn(&V) -> bool,
    ) {
        for key in self.matching_keys(item) {
            if !keep(&self.entries[&key]) {
                self.remove(&key);
            }
        }
    }
    /// Removes every entry for the same item as `item`.
    pub(crate) fn remove_matching(&mut self, item: &SynchronizationItem) {
        self.retain_matching(item, |_| false);
    }
    /// Entries whose item carries this remote identity, in key order.
    pub(crate) fn with_remote<'a>(&'a self, id: &RemoteId) -> impl Iterator<Item = &'a V> + 'a {
        self.remote_ids
            .get(id)
            .into_iter()
            .flatten()
            .map(move |key| &self.entries[key])
    }
    /// Entries whose issue has one of `kinds`' categories, in key order per category.
    pub(crate) fn with_kinds<'a>(
        &'a self,
        kinds: &[SynchronizationIssueKind],
    ) -> impl Iterator<Item = (&'a SynchronizationItem, &'a V)> + 'a {
        let mut tags: Vec<u8> = kinds.iter().map(|kind| tag(*kind)).collect();
        tags.sort_unstable();
        tags.dedup();
        tags.into_iter()
            .filter_map(move |tag| self.kinds.get(&tag))
            .flatten()
            .map(move |key| (key, &self.entries[key]))
    }
    /// The first entry in key order that satisfies `wanted` and whose issue has one of `kinds`'
    /// categories. Stops at the first of each category, so its cost does not grow with the map.
    pub(crate) fn first_with_kinds<'a>(
        &'a self,
        kinds: &[SynchronizationIssueKind],
        wanted: impl Fn(&SynchronizationItem) -> bool,
    ) -> Option<&'a V> {
        kinds
            .iter()
            .filter_map(|kind| self.kinds.get(&tag(*kind))?.iter().find(|key| wanted(key)))
            .min()
            .map(|key| &self.entries[key])
    }
    /// Whether every entry has one of `kinds`' categories.
    pub(crate) fn only_kinds(&self, kinds: &[SynchronizationIssueKind]) -> bool {
        self.kinds
            .keys()
            .all(|entry| kinds.iter().any(|kind| tag(*kind) == *entry))
    }
    /// Whether any entry has one of `kinds`' categories.
    pub(crate) fn any_kind(&self, kinds: &[SynchronizationIssueKind]) -> bool {
        kinds
            .iter()
            .any(|kind| self.kinds.contains_key(&tag(*kind)))
    }
}
impl<'a, V> IntoIterator for &'a ItemMap<V> {
    type Item = (&'a SynchronizationItem, &'a V);
    type IntoIter = btree_map::Iter<'a, SynchronizationItem, V>;
    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::DateTime;

    fn item(id: Option<&str>, remote: Option<&str>, path: Option<&str>) -> SynchronizationItem {
        SynchronizationItem {
            item_id: id.map(|id| ItemId(id.into())),
            local_path: path.map(Path::from),
            display_name: None,
            remote_id: remote.map(|id| RemoteId(id.into())),
        }
    }
    fn pending(
        item: SynchronizationItem,
        kind: SynchronizationIssueKind,
    ) -> SynchronizationPending {
        SynchronizationPending {
            item,
            issue: SynchronizationIssue {
                kind,
                retryable: true,
            },
            since: DateTime { unix_millis: 0 },
            missing: Vec::new(),
            interruption: None,
        }
    }

    #[test]
    fn matching_agrees_with_a_scan_of_every_entry() {
        let items = [
            item(Some("a"), Some("r1"), Some("x")),
            item(Some("b"), Some("r1"), Some("x")),
            item(None, Some("r1"), Some("y")),
            item(None, Some("r2"), Some("x")),
            item(None, None, Some("x")),
            item(Some("a"), None, None),
            item(None, None, Some("z")),
        ];
        let mut map = ItemMap::default();
        for (index, entry) in items.iter().enumerate() {
            let mut key = entry.clone();
            key.display_name = Some(index.to_string());
            map.insert(
                key,
                pending(entry.clone(), SynchronizationIssueKind::Deferred),
            );
        }
        for probe in items
            .iter()
            .chain([&item(Some("c"), Some("r2"), Some("z"))])
        {
            let indexed: Vec<_> = map.matching(probe).map(|p| p.item.clone()).collect();
            let scanned: Vec<_> = map
                .values()
                .filter(|p| same_item(&p.item, probe))
                .map(|p| p.item.clone())
                .collect();
            assert_eq!(indexed, scanned, "{probe:?}");
        }
    }

    #[test]
    fn indexes_follow_replacement_update_and_removal() {
        let mut map = ItemMap::default();
        let one = item(Some("a"), Some("r"), Some("p"));
        map.insert(
            one.clone(),
            pending(one.clone(), SynchronizationIssueKind::Deferred),
        );
        assert!(map.any_kind(&[SynchronizationIssueKind::Deferred]));
        map.update(&one, |p| p.issue.kind = SynchronizationIssueKind::Conflict);
        assert!(!map.any_kind(&[SynchronizationIssueKind::Deferred]));
        assert_eq!(
            map.with_kinds(&[SynchronizationIssueKind::Conflict])
                .count(),
            1
        );
        let kinds = [
            SynchronizationIssueKind::Deferred,
            SynchronizationIssueKind::Conflict,
        ];
        let earlier = item(Some("0"), None, Some("q"));
        map.insert(
            earlier.clone(),
            pending(earlier.clone(), SynchronizationIssueKind::Deferred),
        );
        for wanted in [&one, &earlier] {
            let first = map.first_with_kinds(&kinds, |key| key == wanted);
            assert_eq!(first.map(|pending| &pending.item), Some(wanted));
        }
        let first = map.first_with_kinds(&kinds, |_| true);
        assert_eq!(
            first.map(|pending| &pending.item),
            Some((&one).min(&earlier))
        );
        map.remove_matching(&earlier);
        assert_eq!(map.with_remote(&RemoteId("r".into())).count(), 1);
        map.retain_matching(&item(None, None, Some("p")), |p| {
            p.issue.kind == SynchronizationIssueKind::Conflict
        });
        assert_eq!(map.len(), 1);
        map.remove_matching(&item(Some("a"), None, None));
        assert!(map.is_empty());
        assert!(map.item_ids.is_empty() && map.remote_ids.is_empty());
        assert!(map.paths.is_empty() && map.kinds.is_empty());
    }
}
