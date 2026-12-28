//! Latest read-only evidence for cooperative invalidation, independent of queue backpressure.
//! This channel carries facts only; Analyzer remains the sole synchronization decision maker.
//!
//! Source-local revisions order deliveries within one session. As in Lamport
//! (1978), <https://lamport.azurewebsites.net/pubs/time-clocks.pdf>, independent
//! sources are not ordered by wall clocks. A local/remote pair is only a known
//! observation horizon: it is not a causal vector clock for external writers.
use crate::{
    detectors::{
        observation::{LocalObservation, RemoteObservation},
        File, ObservationCoverage,
    },
    models::{Evidence, FileState, ItemId, LocalIdentity, Path, RemoteId},
};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Weak,
    },
};
use tokio::sync::watch;

/// Positions refer to the same immutable capture held by Context and the mailbox.
/// Compare by key and value so producer ordering does not invalidate a guard.
struct Indexed<K, T> {
    entries: Arc<Vec<Arc<T>>>,
    positions: BTreeMap<K, usize>,
}
impl<K: Ord, T> Indexed<K, T> {
    fn new(entries: Arc<Vec<Arc<T>>>, key: impl Fn(&T) -> Option<K>) -> Self {
        let positions = entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| key(e).map(|k| (k, i)))
            .collect();
        Self { entries, positions }
    }
    fn get<Q: Ord + ?Sized>(&self, key: &Q) -> Option<&T>
    where
        K: std::borrow::Borrow<Q>,
    {
        self.positions.get(key).map(|i| &*self.entries[*i])
    }
    fn values(&self) -> impl Iterator<Item = &T> {
        self.positions.values().map(|i| &*self.entries[*i])
    }
}
impl<K: Ord, T: PartialEq> PartialEq for Indexed<K, T> {
    fn eq(&self, other: &Self) -> bool {
        self.positions.keys().eq(other.positions.keys()) && self.values().eq(other.values())
    }
}

#[derive(Default)]
struct EvidenceSet {
    local: Option<Indexed<Path, LocalObservation>>,
    remote: Option<Indexed<RemoteId, RemoteObservation>>,
    local_generation: u64,
    remote_generation: u64,
    local_unknown: bool,
    remote_unknown: bool,
    /// Collection epochs of the captures above.
    local_epoch: u64,
    remote_epoch: u64,
}
/// One current capture per source, not a second queue of synchronization operations.
pub(crate) struct Observations {
    latest: Mutex<EvidenceSet>,
    revision: watch::Sender<u64>,
    /// Dispatched downloads that the user may give up, for as long as they run.
    cancellable: Mutex<BTreeMap<ItemId, Weak<AtomicBool>>>,
}
impl Default for Observations {
    fn default() -> Self {
        Self {
            latest: Mutex::default(),
            revision: watch::channel(0).0,
            cancellable: Mutex::default(),
        }
    }
}
impl Observations {
    /// Current remote ancestor identities for resource admission, never timestamp order.
    pub(super) fn ancestors(
        &self,
        ids: &[RemoteId],
        root: &RemoteId,
    ) -> Option<std::collections::BTreeSet<RemoteId>> {
        let latest = self.latest.lock().unwrap();
        let mut result = std::collections::BTreeSet::new();
        for id in ids {
            let mut current = id.clone();
            let mut seen = std::collections::BTreeSet::new();
            while &current != root {
                if !seen.insert(current.clone()) {
                    return None;
                }
                result.insert(current.clone());
                let entry = latest.remote.as_ref()?.get(&current)?;
                let Evidence::Known(parents) = &entry.parents else {
                    return None;
                };
                if parents.len() != 1 {
                    return None;
                }
                current = parents[0].clone();
            }
        }
        Some(result)
    }
    /// Publishes content, coverage and source revision under one lock. A skipped
    /// generation is safe here because every envelope is a full scoped capture;
    /// provider deltas are normalized by their owning observer before this boundary.
    pub(crate) fn capture(&self, capture: &crate::detectors::observation::models::ScopeCapture) {
        use crate::detectors::observation::models::CaptureEntries;
        {
            let mut latest = self.latest.lock().unwrap();
            let (known, epoch) = match &capture.entries {
                CaptureEntries::Local(_) => (latest.local_generation, &mut latest.local_epoch),
                CaptureEntries::Remote(_) => (latest.remote_generation, &mut latest.remote_epoch),
            };
            if capture.generation > known {
                *epoch = capture.collect_epoch;
            }
        }
        match &capture.entries {
            CaptureEntries::Local(entries) => {
                self.publish_local(entries, capture.coverage, Some(capture.generation))
            }
            CaptureEntries::Remote(entries) => {
                self.publish_remote(entries, capture.coverage, Some(capture.generation))
            }
        }
    }
    /// Whether `source` was read completely in `epoch` or later.
    pub(crate) fn read_since(&self, source: super::Source, epoch: u64) -> bool {
        let latest = self.latest.lock().unwrap();
        match source {
            super::Source::Local => {
                latest.local.is_some() && !latest.local_unknown && latest.local_epoch >= epoch
            }
            super::Source::Remote => {
                latest.remote.is_some() && !latest.remote_unknown && latest.remote_epoch >= epoch
            }
        }
    }
    /// Number of the latest capture of `source`.
    pub(crate) fn generation(&self, source: super::Source) -> u64 {
        let latest = self.latest.lock().unwrap();
        match source {
            super::Source::Local => latest.local_generation,
            super::Source::Remote => latest.remote_generation,
        }
    }
    /// Number of the latest local capture, and its entries.
    pub(crate) fn local_entries(&self) -> (u64, Arc<Vec<Arc<LocalObservation>>>) {
        let latest = self.latest.lock().unwrap();
        let entries = latest.local.as_ref().map(|local| local.entries.clone());
        (latest.local_generation, entries.unwrap_or_default())
    }
    /// Whether the item is in the remote scope, outside of the trash.
    pub(crate) fn holds_remote(&self, id: &RemoteId) -> bool {
        let latest = self.latest.lock().unwrap();
        latest.remote.as_ref().is_some_and(|remote| {
            remote.get(id).is_some_and(|entry| {
                entry.state == FileState::Present && entry.trashed == Evidence::Known(false)
            })
        })
    }
    /// Whether the remote scope shows `id` somewhere inside `folder`.
    pub(crate) fn holds_remote_inside(&self, id: &RemoteId, folder: &RemoteId) -> bool {
        let latest = self.latest.lock().unwrap();
        let Some(remote) = &latest.remote else {
            return false;
        };
        let mut current = id.clone();
        let mut visited = std::collections::BTreeSet::new();
        while visited.insert(current.clone()) {
            let parent = remote.get(&current).and_then(|entry| match &entry.parents {
                Evidence::Known(parents) => parents.first().cloned(),
                _ => None,
            });
            match parent {
                Some(parent) if parent == *folder => return true,
                Some(parent) => current = parent,
                None => return false,
            }
        }
        false
    }
    #[cfg(test)]
    pub(crate) fn local(&self, entries: &[LocalObservation], coverage: ObservationCoverage) {
        self.publish_local(
            &Arc::new(entries.iter().cloned().map(Arc::new).collect()),
            coverage,
            None,
        );
    }
    fn publish_local(
        &self,
        entries: &Arc<Vec<Arc<LocalObservation>>>,
        coverage: ObservationCoverage,
        generation: Option<u64>,
    ) {
        let next = (coverage != ObservationCoverage::Unavailable)
            .then(|| Indexed::new(entries.clone(), |e| e.path.clone()));
        let mut latest = self.latest.lock().unwrap();
        if generation.is_some_and(|g| g <= latest.local_generation) {
            return;
        }
        if let Some(generation) = generation {
            latest.local_generation = generation;
        }
        let unknown = coverage != ObservationCoverage::Complete;
        if latest.local == next && latest.local_unknown == unknown {
            latest.local = next;
            return;
        }
        latest.local = next;
        latest.local_unknown = unknown;
        self.revision
            .send_modify(|r| *r = r.checked_add(1).expect("observation revision exhausted"));
    }
    #[cfg(test)]
    pub(crate) fn remote(&self, entries: &[RemoteObservation], coverage: ObservationCoverage) {
        self.publish_remote(
            &Arc::new(entries.iter().cloned().map(Arc::new).collect()),
            coverage,
            None,
        );
    }
    fn publish_remote(
        &self,
        entries: &Arc<Vec<Arc<RemoteObservation>>>,
        coverage: ObservationCoverage,
        generation: Option<u64>,
    ) {
        let next = (coverage != ObservationCoverage::Unavailable)
            .then(|| Indexed::new(entries.clone(), |e| e.remote_id.clone()));
        let mut latest = self.latest.lock().unwrap();
        if generation.is_some_and(|g| g <= latest.remote_generation) {
            return;
        }
        if let Some(generation) = generation {
            latest.remote_generation = generation;
        }
        let unknown = coverage != ObservationCoverage::Complete;
        if latest.remote == next && latest.remote_unknown == unknown {
            latest.remote = next;
            return;
        }
        latest.remote = next;
        latest.remote_unknown = unknown;
        self.revision
            .send_modify(|r| *r = r.checked_add(1).expect("observation revision exhausted"));
    }
    /// Whether a download requested by the user is running for `item`.
    pub(crate) fn cancellable(&self, item: &ItemId) -> bool {
        self.cancellable
            .lock()
            .unwrap()
            .get(item)
            .is_some_and(|flag| flag.strong_count() > 0)
    }
    /// Stops the running download through the same cooperative path as changed evidence:
    /// the operation ends before any local effect, or finishes if it already had one.
    pub(crate) fn cancel(&self, item: &ItemId) {
        let flag = self.cancellable.lock().unwrap().remove(item);
        if let Some(flag) = flag.and_then(|flag| flag.upgrade()) {
            flag.store(true, Ordering::Release);
            self.revision
                .send_modify(|r| *r = r.checked_add(1).expect("observation revision exhausted"));
        }
    }
    pub(crate) fn guard(self: &Arc<Self>, file: &File) -> Guard {
        let latest = self.latest.lock().unwrap();
        let path = file.local.path.clone();
        let ancestors = path
            .as_ref()
            .map(|p| {
                p.ancestors()
                    .skip(1)
                    .filter_map(|p| {
                        let entry = latest.local.as_ref()?.get(p)?;
                        match &entry.identity {
                            Evidence::Known(id) => Some((p.to_path_buf(), id.clone())),
                            _ => None,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut remote_ancestors = Vec::new();
        let mut ancestors_valid = !latest.remote_unknown;
        // An item in the remote trash no longer depends on the place it had: the folders above it
        // are usually trashed with it. Its own state still tells when it comes back.
        let trashed =
            file.remote.state == FileState::Absent && file.remote.trashed == Evidence::Known(true);
        if let Some(entries) = latest.remote.as_ref().filter(|_| !trashed) {
            let mut pending = match &file.remote.parents {
                Evidence::Known(parents) => parents.clone(),
                _ => Vec::new(),
            };
            if let Evidence::Known(parent) = &file.environment.destination_remote_parent_id {
                pending.push(parent.clone());
            }
            let mut visited = std::collections::BTreeSet::new();
            for parent in pending {
                let mut current = parent;
                let mut chain = std::collections::BTreeSet::new();
                while current != file.environment.remote_root_id {
                    if !chain.insert(current.clone()) {
                        ancestors_valid = false;
                        break;
                    }
                    if !visited.insert(current.clone()) {
                        break;
                    }
                    let Some(entry) = entries.get(&current) else {
                        ancestors_valid = false;
                        break;
                    };
                    let Evidence::Known(parents) = &entry.parents else {
                        ancestors_valid = false;
                        break;
                    };
                    if parents.len() != 1
                        || entry.state != FileState::Present
                        || entry.trashed != Evidence::Known(false)
                    {
                        ancestors_valid = false;
                        break;
                    }
                    remote_ancestors.push(RemoteAncestor {
                        id: current,
                        name: entry.name.clone(),
                        parents: entry.parents.clone(),
                    });
                    current = parents[0].clone();
                }
            }
        }
        Guard {
            remote_ancestors,
            ancestors_valid,
            source: self.clone(),
            path,
            local: file.local.clone(),
            displaced_by: file.environment.displaced_by.clone(),
            remote: file.remote.clone(),
            ancestors,
            cancelled: None,
        }
    }
}
#[derive(Clone)]
struct RemoteAncestor {
    id: RemoteId,
    name: Evidence<String>,
    parents: Evidence<Vec<RemoteId>>,
}
#[derive(Clone)]
pub(crate) struct Guard {
    remote_ancestors: Vec<RemoteAncestor>,
    ancestors_valid: bool,
    source: Arc<Observations>,
    path: Option<Path>,
    local: crate::inventory::models::LocalState,
    displaced_by: Option<Arc<Path>>,
    remote: crate::inventory::models::RemoteState,
    ancestors: Vec<(Path, LocalIdentity)>,
    cancelled: Option<Arc<AtomicBool>>,
}
impl Guard {
    /// Lets the user give up this effect while the guard is held.
    pub(super) fn cancellable(mut self, item: ItemId) -> Self {
        let flag = Arc::new(AtomicBool::new(false));
        let mut running = self.source.cancellable.lock().unwrap();
        running.retain(|_, flag| flag.strong_count() > 0);
        running.insert(item, Arc::downgrade(&flag));
        drop(running);
        self.cancelled = Some(flag);
        self
    }
    /// Whether the user gave this effect up, as opposed to its evidence changing.
    pub(crate) fn cancelled(&self) -> bool {
        self.cancelled
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
    }
    /// Cooperative invalidation only: unknown evidence is not a contradiction.
    /// Operations must still perform their own filesystem/provider preconditions
    /// immediately before effects and confirmation. New admission is stricter.
    pub(crate) fn current(&self) -> bool {
        !self.cancelled() && self.matches(true)
    }
    /// Admission may analyze current tombstones whose ancestors are already
    /// trashed. Only effect admission requires live ancestor preconditions.
    pub(super) fn observed_current(&self) -> bool {
        self.matches(false)
    }
    /// For an item that is no longer in the remote scope, whose folders there are of no concern.
    pub(crate) fn outside_the_scope(mut self) -> Self {
        self.remote_ancestors.clear();
        self.ancestors_valid = true;
        self
    }
    fn matches(&self, ancestry: bool) -> bool {
        let latest = self.source.latest.lock().unwrap();
        if (ancestry && !self.ancestors_valid)
            || (!ancestry && (latest.local_unknown || latest.remote_unknown))
        {
            return false;
        }
        if let Some(entries) = &latest.local {
            // Missing one pathname is not absence of a bound incarnation. Even
            // an ambiguous inode alias elsewhere invalidates destructive absence, except the
            // confirmed file of the item that this one replaced.
            if self.local.state == FileState::Absent
                && matches!(self.local.identity, Evidence::Known(_))
                && entries.values().any(|now| {
                    now.identity == self.local.identity
                        && (now.path.is_none() || now.path.as_ref() != self.displaced_by.as_deref())
                })
            {
                return false;
            }
            if self.ancestors.iter().any(|(path, id)| {
                entries.get(path).map_or(!latest.local_unknown, |e| {
                    changed(&Evidence::Known(id.clone()), &e.identity, ancestry)
                })
            }) {
                return false;
            }
            if let Some(path) = &self.path {
                match (self.local.state, entries.get(path)) {
                    (FileState::Absent, Some(now)) => {
                        if !crate::evidence::another_incarnation(
                            &now.identity,
                            &self.local.identity,
                        ) {
                            return false;
                        }
                    }
                    (FileState::Present, Some(now)) => {
                        if changed(&self.local.identity, &now.identity, ancestry)
                            || changed(&self.local.kind, &now.kind, ancestry)
                        {
                            return false;
                        }
                        if self.local.kind != Evidence::Known(crate::models::FileKind::Directory)
                            && (changed(&self.local.size, &now.size, ancestry)
                                || changed(&self.local.checksum, &now.checksum, ancestry))
                        {
                            return false;
                        }
                    }
                    (FileState::Present, None) if !latest.local_unknown => return false,
                    _ => {}
                }
            }
        }
        if let Some(entries) = latest.remote.as_ref().filter(|_| ancestry) {
            if self.remote_ancestors.iter().any(|old| {
                entries.get(&old.id).map_or(!latest.remote_unknown, |now| {
                    (matches!(now.state, FileState::Absent | FileState::OutsideScope))
                        || changed(&Evidence::Known(false), &now.trashed, true)
                        || changed(&old.name, &now.name, true)
                        || changed(&old.parents, &now.parents, true)
                })
            }) {
                return false;
            }
        }
        if let (Some(entries), Some(id)) = (&latest.remote, &self.remote.id) {
            let Some(now) = entries.get(id) else {
                return latest.remote_unknown || self.remote.state != FileState::Present;
            };
            if (self.remote.state != now.state
                && !(ancestry && matches!(now.state, FileState::Unknown | FileState::Unavailable)))
                || changed(&self.remote.name, &now.name, ancestry)
                || changed(&self.remote.parents, &now.parents, ancestry)
                || changed(&self.remote.trashed, &now.trashed, ancestry)
                || changed(&self.remote.version, &now.version, ancestry)
            {
                return false;
            }
        }
        true
    }
    /// Cancellation is requested only on changed relevant evidence, never on progress ticks.
    pub(crate) async fn invalidated(&self) {
        let mut revision = self.source.revision.subscribe();
        loop {
            if !self.current() {
                return;
            }
            if revision.changed().await.is_err() {
                return;
            }
        }
    }
}

fn changed<T: PartialEq>(before: &Evidence<T>, now: &Evidence<T>, tolerate_unknown: bool) -> bool {
    if tolerate_unknown {
        matches!((before, now), (Evidence::Known(a), Evidence::Known(b)) if a != b)
    } else {
        before != now
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detectors::observation::models::{CaptureEntries, ObservationScope, ScopeCapture};
    #[test]
    fn a_trashed_item_does_not_need_its_former_parent() {
        let mut file = crate::orchestrator::analyzer::tests::fixture();
        file.remote.parents = Evidence::Known(vec![RemoteId("trashed parent".into())]);
        let observations = Arc::new(Observations::default());
        observations.remote(&[], ObservationCoverage::Complete);
        assert!(!observations.guard(&file).ancestors_valid);
        file.remote.state = FileState::Absent;
        assert!(!observations.guard(&file).ancestors_valid);
        file.remote.trashed = Evidence::Known(true);
        assert!(observations.guard(&file).ancestors_valid);
    }
    #[test]
    fn partial_evidence_invalidates_only_positive_relevant_changes() {
        let file = crate::orchestrator::analyzer::tests::fixture();
        let observations = Arc::new(Observations::default());
        let mut entry = RemoteObservation {
            scope: Arc::new(ObservationScope {
                account_id: file.identity.account_id.clone(),
                provider_id: crate::ProviderId("google".into()),
                sync_root_id: file.identity.sync_root_id.clone(),
            }),
            state: file.remote.state,
            remote_id: file.remote.id.clone(),
            name: file.remote.name.clone(),
            parents: file.remote.parents.clone(),
            mime_type: file.remote.mime_type.clone(),
            size: file.remote.size.clone(),
            checksum: file.remote.checksum.clone(),
            version: file.remote.version.clone(),
            modified_time: file.remote.modified_time.clone(),
            trashed: file.remote.trashed.clone(),
            capabilities: file.remote.capabilities.clone(),
            observed_at: file.observations.observed_at,
            coverage: ObservationCoverage::Partial,
        };
        let guard = observations.guard(&file);
        let entries = Arc::new(vec![Arc::new(entry.clone())]);
        observations.publish_remote(&entries, ObservationCoverage::Partial, Some(1));
        let revision = *observations.revision.borrow();
        let newer = Arc::new(vec![Arc::new(entry.clone())]);
        observations.publish_remote(&newer, ObservationCoverage::Partial, Some(2));
        assert_eq!(*observations.revision.borrow(), revision);
        assert!(Arc::ptr_eq(
            &observations
                .latest
                .lock()
                .unwrap()
                .remote
                .as_ref()
                .unwrap()
                .entries,
            &newer
        ));
        assert_eq!(Arc::strong_count(&entries), 1);
        assert!(guard.current());
        assert!(!guard.observed_current());
        entry.name = Evidence::NotCollected;
        observations.remote(&[entry.clone()], ObservationCoverage::Partial);
        assert!(
            guard.current(),
            "unknown cannot establish a concurrent rename"
        );
        entry.name = Evidence::Known("concurrent.txt".into());
        observations.remote(&[entry], ObservationCoverage::Partial);
        assert!(
            !guard.current(),
            "positive rename evidence invalidates the effect"
        );
        observations.remote(&[], ObservationCoverage::Partial);
        assert!(
            guard.current(),
            "a partial capture cannot establish absence"
        );
        observations.remote(&[], ObservationCoverage::Complete);
        assert!(!guard.current(), "a complete capture establishes absence");
    }
    #[test]
    fn incomplete_capture_blocks_new_admission_without_claiming_a_change_or_accepting_late_delivery(
    ) {
        let file = crate::orchestrator::analyzer::tests::fixture();
        let observations = Arc::new(Observations::default());
        let capture = |generation, coverage| ScopeCapture {
            account_id: file.identity.account_id.clone(),
            provider_id: crate::ProviderId("google".into()),
            sync_root_id: file.identity.sync_root_id.clone(),
            local_root: file.environment.local_root.0.clone(),
            remote_root_id: file.environment.remote_root_id.clone(),
            collect_epoch: 0,
            generation,
            coverage,
            observed_at: file.observations.observed_at,
            entries: CaptureEntries::Remote(std::sync::Arc::new(Vec::new())),
        };
        let guard = observations.guard(&file);
        assert!(guard.current());
        observations.capture(&capture(2, ObservationCoverage::Partial));
        assert!(!guard.observed_current());
        assert!(
            guard.current(),
            "unknown is not proof that an in-flight source changed"
        );
        observations.capture(&capture(1, ObservationCoverage::Complete));
        assert!(!guard.observed_current());
        assert_eq!(observations.latest.lock().unwrap().remote_generation, 2);
    }
}
