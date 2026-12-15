//! Scope invalidation derived from verified Operator receipts.
use std::collections::{BTreeMap, HashMap};

use crate::{
    detectors::File,
    inventory::models::AppliedEffect,
    models::{Evidence, ItemId, LocalIdentity, Path, RemoteId},
};

/// Effects whose captures have not been observed yet, indexed by the keys a File can
/// depend on. Every admitted File is checked against them, and a first synchronization
/// records one effect per projected item: a linear search made that check quadratic.
#[derive(Default)]
pub(super) struct Refresh {
    floor: u64,
    /// Epochs of the effects newer than `floor`, in order.
    epochs: std::collections::BTreeSet<u64>,
    /// Newest effect epoch per key. Entries at or below `floor` are inert, because only
    /// effects newer than a File's evidence, itself not older than `floor`, can match.
    index: Index,
}

#[derive(Default)]
struct Index {
    items: HashMap<ItemId, u64>,
    local_identities: HashMap<LocalIdentity, u64>,
    local_paths: BTreeMap<Path, u64>,
    remote_ids: HashMap<RemoteId, u64>,
    remote_parents: HashMap<RemoteId, u64>,
    remote_slots: HashMap<(RemoteId, String), u64>,
}

fn newest<K: Eq + std::hash::Hash>(map: &mut HashMap<K, u64>, key: K, epoch: u64) {
    let entry = map.entry(key).or_insert(epoch);
    *entry = (*entry).max(epoch);
}

impl Index {
    fn record(&mut self, epoch: u64, effect: Dependencies) {
        if let Some(item) = effect.item {
            newest(&mut self.items, item, epoch);
        }
        if let Some(identity) = effect.local_identity {
            newest(&mut self.local_identities, identity, epoch);
        }
        for path in effect.local_paths {
            let entry = self.local_paths.entry(path).or_insert(epoch);
            *entry = (*entry).max(epoch);
        }
        if let Some(id) = effect.remote_id {
            newest(&mut self.remote_ids, id, epoch);
        }
        for parent in effect.remote_parents {
            newest(&mut self.remote_parents, parent, epoch);
        }
        for slot in effect.remote_slots {
            newest(&mut self.remote_slots, slot, epoch);
        }
    }

    /// Whether an effect newer than `epoch` shares a dependency with `file`: the same
    /// item, incarnation or remote slot, a path containing or contained by one of the
    /// File's paths, or a remote parent-child relation in either direction.
    fn newer(&self, epoch: u64, file: &Dependencies) -> bool {
        let newer = |found: Option<&u64>| found.is_some_and(|effect| *effect > epoch);
        file.item
            .as_ref()
            .is_some_and(|item| newer(self.items.get(item)))
            || file
                .local_identity
                .as_ref()
                .is_some_and(|identity| newer(self.local_identities.get(identity)))
            || file.local_paths.iter().any(|path| {
                path.ancestors()
                    .any(|ancestor| newer(self.local_paths.get(ancestor)))
                    || self
                        .local_paths
                        .range::<Path, _>(path..)
                        .take_while(|(effect, _)| effect.starts_with(path))
                        .any(|(_, effect)| *effect > epoch)
            })
            || file.remote_id.as_ref().is_some_and(|id| {
                newer(self.remote_ids.get(id)) || newer(self.remote_parents.get(id))
            })
            || file
                .remote_parents
                .iter()
                .any(|parent| newer(self.remote_ids.get(parent)))
            || file
                .remote_slots
                .iter()
                .any(|slot| newer(self.remote_slots.get(slot)))
    }
}

#[derive(Default)]
pub(super) struct Dependencies {
    item: Option<ItemId>,
    local_identity: Option<LocalIdentity>,
    local_paths: Vec<Path>,
    remote_id: Option<RemoteId>,
    remote_slots: Vec<(RemoteId, String)>,
    remote_parents: Vec<RemoteId>,
}

fn known_identity(evidence: &Evidence<LocalIdentity>) -> Option<LocalIdentity> {
    match evidence {
        Evidence::Known(identity) => Some(identity.clone()),
        _ => None,
    }
}

impl Dependencies {
    fn for_file(file: &File) -> Self {
        let mut result = Self {
            item: file.identity.item_id.clone(),
            local_identity: known_identity(&file.identity.local_identity),
            remote_id: file
                .identity
                .remote_id
                .clone()
                .or_else(|| file.remote.id.clone()),
            ..Self::default()
        };
        result.local_paths.extend(file.local.path.clone());
        if let Some(state) = &file.baseline.local {
            result.local_paths.extend(state.path.clone());
        }
        if let (Evidence::Known(parent), Evidence::Known(name), Evidence::Known(mime)) = (
            &file.environment.destination_local_parent,
            &file.remote.name,
            &file.remote.mime_type,
        ) {
            if let Some(name) = crate::projections::local_name(name, mime) {
                result.local_paths.push(parent.join(name));
            }
        }
        if let Evidence::Known(parents) = &file.remote.parents {
            result.remote_parents.extend(parents.iter().cloned());
            if let Evidence::Known(name) = &file.remote.name {
                result
                    .remote_slots
                    .extend(parents.iter().map(|parent| (parent.clone(), name.clone())));
            }
        }
        if let Evidence::Known(parent) = &file.environment.destination_remote_parent_id {
            result.remote_parents.push(parent.clone());
            for name in [&file.local.name, &file.remote.name] {
                if let Evidence::Known(name) = name {
                    result.remote_slots.push((parent.clone(), name.clone()));
                }
            }
        }
        result
    }

    pub(super) fn for_effect(item: ItemId, effect: &AppliedEffect) -> Option<Self> {
        let local = effect.local.as_ref()?;
        let remote = effect.remote.as_ref()?;
        let path = local.path.clone()?;
        let id = effect.remote_id.clone().or_else(|| remote.id.clone())?;
        let (Evidence::Known(parents), Evidence::Known(name)) = (&remote.parents, &remote.name)
        else {
            return None;
        };
        if parents.is_empty() || path.as_os_str().is_empty() {
            return None;
        }
        Some(Self {
            item: Some(item),
            local_identity: known_identity(&local.identity),
            local_paths: vec![path],
            remote_id: Some(id),
            remote_slots: parents
                .iter()
                .map(|parent| (parent.clone(), name.clone()))
                .collect(),
            remote_parents: parents.clone(),
        })
    }

    /// A local effect leaves the remote item unchanged, so its remote scope comes
    /// from the operated File. Without this, every local projection waited for a
    /// refresh of the whole account before any other item could be admitted.
    pub(super) fn for_local_effect(
        item: ItemId,
        effect: &AppliedEffect,
        file: &File,
    ) -> Option<Self> {
        if effect.remote.is_some() {
            return None;
        }
        let local = effect.local.as_ref()?;
        let path = local
            .path
            .clone()
            .filter(|path| !path.as_os_str().is_empty())?;
        let mut result = Self::for_file(file);
        result.item = Some(item);
        if let Some(identity) = known_identity(&local.identity) {
            result.local_identity = Some(identity);
        }
        result.local_paths.push(path);
        if result.remote_id.is_none() {
            result.remote_id = effect.remote_id.clone();
        }
        Some(result)
    }

    pub(super) fn include_source_path(mut self, path: Option<Path>) -> Self {
        self.local_paths.extend(path);
        self
    }
}

impl Refresh {
    pub(super) fn record(&mut self, epoch: u64, affected: Dependencies) {
        self.epochs.insert(epoch);
        self.index.record(epoch, affected);
    }

    pub(super) fn advance(&mut self, epoch: u64) {
        if epoch <= self.floor {
            return;
        }
        self.floor = epoch;
        self.epochs = self.epochs.split_off(&(epoch + 1));
        if self.epochs.is_empty() {
            self.index = Index::default();
        }
    }

    pub(super) fn latest_epoch(&self) -> u64 {
        self.epochs.last().copied().unwrap_or(self.floor)
    }

    pub(super) fn pending(&self) -> bool {
        !self.epochs.is_empty()
    }

    pub(super) fn current(&mut self, file: &File, complete_epoch: Option<u64>) -> bool {
        if let Some(epoch) = complete_epoch {
            // Once both collections have covered an effect, older queued pairs can no longer
            // supersede that evidence. This also bounds the retained mutation history.
            if let Some(covered) = self.epochs.range(..=epoch).next_back().copied() {
                self.advance(covered);
            }
        }
        let epoch = complete_epoch.unwrap_or(0);
        if epoch < self.floor {
            return false;
        }
        if self.epochs.last().is_none_or(|latest| *latest <= epoch) {
            return true;
        }
        !self.index.newer(epoch, &Dependencies::for_file(file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::analyzer::tests::fixture;

    #[test]
    fn awaiting_a_confirmed_effect_blocks_its_slot_and_dependencies() {
        let file = fixture();
        let mut refresh = Refresh::default();
        let effect = AppliedEffect {
            local: Some(file.local.clone()),
            remote: Some(file.remote.clone()),
            remote_id: file.remote.id.clone(),
            verified: true,
        };
        refresh.record(
            1,
            Dependencies::for_effect(file.identity.item_id.clone().unwrap(), &effect).unwrap(),
        );
        assert!(!refresh.current(&file, Some(0)));
        assert!(!refresh.current(&file, None));

        let mut other = file.clone();
        other.identity.item_id = None;
        other.identity.local_identity = Evidence::NotCollected;
        other.identity.remote_id = Some(RemoteId("other".into()));
        other.remote.id = other.identity.remote_id.clone();
        other.baseline.local = None;
        other.local.path = Some("folder/file.txt/child".into());
        other.remote.name = Evidence::Known("unrelated-name".into());
        assert!(!refresh.current(&other, Some(0)));

        other.local.path = Some("folder/sibling.txt".into());
        assert!(refresh.current(&other, Some(0)));
        other.remote.name = file.remote.name.clone();
        assert!(!refresh.current(&other, Some(0)));
        assert!(refresh.current(&other, Some(1)));
        assert!(!refresh.current(&file, Some(0)));
    }
}

#[cfg(test)]
mod local_effect_tests {
    use super::*;
    use crate::orchestrator::analyzer::tests::fixture;

    #[test]
    fn a_local_projection_waits_only_for_its_own_scope() {
        let mut file = fixture();
        file.local.path = Some("folder/file.txt.dsync".into());
        let effect = AppliedEffect {
            local: Some(file.local.clone()),
            remote: None,
            remote_id: file.remote.id.clone(),
            verified: true,
        };
        let item = file.identity.item_id.clone().unwrap();
        assert!(Dependencies::for_effect(item.clone(), &effect).is_none());
        let mut refresh = Refresh::default();
        refresh.record(
            1,
            Dependencies::for_local_effect(item, &effect, &file).unwrap(),
        );
        assert!(!refresh.current(&file, Some(0)));

        let mut sibling = file.clone();
        sibling.identity.item_id = None;
        sibling.identity.local_identity = Evidence::NotCollected;
        sibling.identity.remote_id = Some(RemoteId("sibling".into()));
        sibling.remote.id = sibling.identity.remote_id.clone();
        sibling.baseline.local = None;
        sibling.environment.destination_local_parent = Evidence::NotCollected;
        sibling.local.path = Some("folder/sibling.txt.dsync".into());
        sibling.remote.name = Evidence::Known("sibling.txt".into());
        assert!(refresh.current(&sibling, Some(0)));

        // The same remote slot or a path inside the effect still waits.
        let mut same_slot = sibling.clone();
        same_slot.remote.name = file.remote.name.clone();
        assert!(!refresh.current(&same_slot, Some(0)));
        let mut nested = sibling;
        nested.local.path = Some("folder/file.txt.dsync/child".into());
        assert!(!refresh.current(&nested, Some(0)));
        assert!(refresh.current(&nested, Some(1)));
    }
}

#[cfg(test)]
mod representation_tests {
    use super::*;
    use crate::{
        inventory::models::{AppliedEffect, Baseline},
        models::FileState,
    };
    #[test]
    fn representation_transition_invalidates_the_retired_placeholder_slot() {
        let mut original = crate::orchestrator::analyzer::tests::fixture();
        original.local.path = Some("file.txt.dsync".into());
        let mut content = original.local.clone();
        content.path = Some("file.txt".into());
        if let Evidence::Known(identity) = &mut content.identity {
            identity.inode += 1;
        }
        let effect = AppliedEffect {
            local: Some(content),
            remote: Some(original.remote.clone()),
            remote_id: original.remote.id.clone(),
            verified: true,
        };
        let dependencies =
            Dependencies::for_effect(original.identity.item_id.clone().unwrap(), &effect)
                .unwrap()
                .include_source_path(original.local.path.clone());
        let mut stale = original.clone();
        stale.identity.item_id = None;
        stale.identity.remote_id = None;
        stale.remote.id = None;
        stale.remote.state = FileState::Absent;
        stale.remote.parents = Evidence::NotCollected;
        stale.remote.name = Evidence::NotCollected;
        stale.baseline = Baseline::never_synced();
        let mut refresh = Refresh::default();
        refresh.record(1, dependencies);
        assert!(!refresh.current(&stale, Some(0)));
        assert!(refresh.current(&stale, Some(1)));
    }
}

#[cfg(test)]
mod index_tests {
    use super::*;
    use crate::orchestrator::analyzer::tests::fixture;

    fn effect(index: usize) -> Dependencies {
        Dependencies {
            item: Some(ItemId(format!("item-{index}"))),
            local_paths: vec![format!("group/folder/file{index}.txt.dsync").into()],
            remote_id: Some(RemoteId(format!("remote-{index}"))),
            remote_parents: vec![RemoteId("folder".into())],
            remote_slots: vec![(RemoteId("folder".into()), format!("file{index}.txt"))],
            ..Dependencies::default()
        }
    }

    /// One effect per projected item is recorded during a first synchronization; every
    /// dependency of a File must still find the matching one among them.
    #[test]
    fn each_dependency_kind_finds_its_effect_among_many_unrelated_ones() {
        let mut refresh = Refresh::default();
        refresh.record(
            1,
            Dependencies {
                item: Some(ItemId("target".into())),
                local_paths: vec!["group/target".into()],
                remote_id: Some(RemoteId("target-remote".into())),
                remote_parents: vec![RemoteId("target-parent".into())],
                remote_slots: vec![(RemoteId("slot-parent".into()), "slot".into())],
                ..Dependencies::default()
            },
        );
        for index in 0..2_000 {
            refresh.record(2 + index as u64, effect(index));
        }
        let unrelated = || {
            let mut file = fixture();
            file.identity.item_id = None;
            file.identity.local_identity = Evidence::NotCollected;
            file.identity.remote_id = Some(RemoteId("unrelated".into()));
            file.remote.id = file.identity.remote_id.clone();
            file.remote.parents = Evidence::Known(vec![RemoteId("elsewhere".into())]);
            file.remote.name = Evidence::Known("unrelated.txt".into());
            file.baseline.local = None;
            file.environment.destination_local_parent = Evidence::NotCollected;
            file.environment.destination_remote_parent_id = Evidence::NotCollected;
            file.local.path = Some("elsewhere/unrelated.txt".into());
            file
        };
        assert!(refresh.current(&unrelated(), Some(0)));

        let mut same_item = unrelated();
        same_item.identity.item_id = Some(ItemId("target".into()));
        let mut inside = unrelated();
        inside.local.path = Some("group/target/child.txt".into());
        let mut containing = unrelated();
        containing.local.path = Some("group".into());
        let mut same_remote = unrelated();
        same_remote.identity.remote_id = Some(RemoteId("target-remote".into()));
        let mut child_of_effect = unrelated();
        child_of_effect.remote.parents = Evidence::Known(vec![RemoteId("target-remote".into())]);
        let mut parent_of_effect = unrelated();
        parent_of_effect.identity.remote_id = Some(RemoteId("target-parent".into()));
        parent_of_effect.remote.id = parent_of_effect.identity.remote_id.clone();
        let mut same_slot = unrelated();
        same_slot.remote.parents = Evidence::Known(vec![RemoteId("slot-parent".into())]);
        same_slot.remote.name = Evidence::Known("slot".into());
        for file in [
            same_item,
            inside,
            containing,
            same_remote,
            child_of_effect,
            parent_of_effect,
            same_slot,
        ] {
            assert!(!refresh.current(&file, Some(0)), "{:?}", file.local.path);
        }

        // Evidence covering an effect admits Files that only that effect blocked.
        let mut sibling = unrelated();
        sibling.local.path = Some("group/folder/file7.txt.dsync".into());
        assert!(!refresh.current(&sibling, Some(8)));
        assert!(refresh.current(&sibling, Some(9)));
        assert_eq!(refresh.latest_epoch(), 2_001);
        refresh.advance(2_001);
        assert!(!refresh.pending());
        assert!(!refresh.current(&sibling, Some(2_000)));
        assert!(refresh.current(&sibling, Some(2_001)));
    }
}
