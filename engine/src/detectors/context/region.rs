//! Assembles again only the Files that a change can reach.
//!
//! Every fact that [`Context::enrich_view`] reads about an item comes from its own observations
//! and record, from the other items of the folders that hold it on either side, or from the
//! chain of folders above it. A change therefore reaches the items it names and the folders it
//! names, on both replicas. The region assembles those from a part of the scope that contains
//! everything they read, with the code that assembles the whole scope, so both give the same
//! Files. A change whose reach is not bounded this way, such as a remote folder that moves with
//! everything below it, is left to a complete assembly.
use super::{
    capture::{identity_key, Captures},
    facts::{birth, destinations, digest, identity_digest, trading, Fact, Facts},
    *,
};
use crate::{
    detectors::observation::models::{CaptureEntries, ScopeCapture},
    inventory::models::{InventoryScopeQuery, InventorySnapshot},
    models::{FileKind, ItemId, RemoteId},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

/// Most entries and records a region may read before a complete assembly is as cheap.
const SMALLEST_LIMIT: usize = 4096;

/// What changed since a view, or what a reader asks about.
#[derive(Default)]
pub(super) struct Seeds {
    /// Folders whose list of items changed.
    folders: BTreeSet<Path>,
    remote_folders: BTreeSet<RemoteId>,
    /// Items that changed on their own.
    pub(super) paths: BTreeSet<Path>,
    pub(super) remotes: BTreeSet<RemoteId>,
    pub(super) items: HashSet<u64>,
    path_digests: HashSet<u64>,
    remote_digests: HashSet<u64>,
    identities: HashSet<u64>,
    /// Folders that appeared, went away or changed place.
    moved: HashSet<u64>,
    /// Folders where a record no longer has its item.
    left: HashSet<u64>,
    /// Remote folders that a record no longer names as its own.
    left_remote: HashSet<u64>,
    /// Records whose remote item may decide something about the rest of its folder.
    beside: HashSet<u64>,
}

impl Seeds {
    pub(super) fn item(&mut self, item: &ItemId) {
        self.items.insert(digest(item));
    }

    /// Asks for the Files of an item, known by any of its keys.
    pub(super) fn follow(&mut self, item: &crate::SynchronizationItem) {
        self.items.extend(item.item_id.as_ref().map(digest));
        self.remotes.extend(item.remote_id.clone());
        self.paths.extend(item.local_path.clone());
    }

    fn local(&mut self, old: Option<&LocalObservation>, new: Option<&LocalObservation>) {
        let directory =
            |entry: &LocalObservation| entry.kind == Evidence::Known(FileKind::Directory);
        let own = matches!((old, new), (Some(old), Some(new))
            if old.kind == new.kind
                && old.state == new.state
                && old.name == new.name
                && old.parent == new.parent
                && old.representation == new.representation
                && (old.identity == new.identity || !directory(new)));
        for entry in [old, new].into_iter().flatten() {
            self.identities.insert(identity_digest(&entry.identity));
            let Some(path) = &entry.path else { continue };
            self.paths.insert(path.clone());
            let origins = entry.origins.iter().flat_map(|origins| origins.iter());
            self.path_digests.extend(origins.map(digest));
            if own {
                continue;
            }
            self.folders
                .extend(path.parent().map(std::path::Path::to_path_buf));
            // Anything here takes the place of a folder that was recorded here.
            self.folders.insert(path.clone());
            if directory(entry) {
                self.moved.insert(identity_digest(&entry.identity));
            }
        }
    }

    /// Whether the change of a remote item stays within its folders.
    fn remote(
        &mut self,
        old: Option<&RemoteObservation>,
        new: Option<&RemoteObservation>,
        only_new_children: impl Fn(&RemoteId) -> bool,
    ) -> bool {
        let Some(id) = [new, old]
            .into_iter()
            .flatten()
            .find_map(|e| e.remote_id.clone())
        else {
            return false;
        };
        let known = |entry: &RemoteObservation| {
            !matches!(entry.state, FileState::Unknown | FileState::Unavailable)
        };
        if !new.is_none_or(known) {
            return false;
        }
        self.remotes.insert(id.clone());
        if matches!((old, new), (Some(old), Some(new))
            if old.name == new.name
                && old.parents == new.parents
                && old.mime_type == new.mime_type
                && old.state == new.state
                && old.trashed == new.trashed)
        {
            return true;
        }
        let entries = || [old, new].into_iter().flatten();
        for entry in entries() {
            let Evidence::Known(parents) = &entry.parents else {
                return false;
            };
            self.remote_folders.extend(parents.iter().cloned());
        }
        // The place of everything below a folder follows from its name and parent.
        if entries().any(|entry| !leaf(entry)) {
            if old.is_some() || !only_new_children(&id) {
                return false;
            }
            self.remote_folders.insert(id);
        }
        true
    }

    fn record(&mut self, old: Option<&Fact>, new: &Fact, record: Option<&InventorySnapshot>) {
        self.items.insert(new.item);
        for fact in [old, Some(new)].into_iter().flatten() {
            self.path_digests.insert(fact.path);
            self.path_digests.insert(fact.baseline_path);
            self.remote_digests.insert(fact.remote);
            self.identities.insert(fact.identity);
        }
        let own = old.is_some_and(|old| {
            old.path == new.path
                && old.remote == new.remote
                && old.shape == new.shape
                && old.ignored == new.ignored
                && (old.identity == new.identity || !new.directory)
        });
        if own {
            return;
        }
        self.beside.insert(new.item);
        self.left.extend(
            old.filter(|old| old.path != new.path || new.ignored)
                .map(|old| old.parent),
        );
        self.left_remote.extend(
            old.filter(|old| old.baseline_parent != new.baseline_parent || new.ignored)
                .map(|old| old.baseline_parent),
        );
        let Some(path) = record.and_then(|record| record.local_path.as_ref()) else {
            return;
        };
        self.folders
            .extend(path.parent().map(std::path::Path::to_path_buf));
        if new.directory || old.is_some_and(|old| old.directory) {
            self.folders.insert(path.clone());
        }
    }
}

/// Whether nothing can be inside a remote item.
fn leaf(entry: &RemoteObservation) -> bool {
    matches!(&entry.mime_type, Evidence::Known(mime)
        if crate::providers::kind(mime) != crate::providers::RemoteKind::Directory)
}

type Changes<'a, T> = Vec<(Option<&'a T>, Option<&'a T>)>;
/// Changed entries between two captures in key order, as (old, new) pairs; `None` when a
/// capture is not in that order.
fn changes<'a, T, K: Ord + ?Sized + 'a>(
    old: &'a [Arc<T>],
    new: &'a [Arc<T>],
    key: impl Fn(&'a T) -> Option<&'a K>,
    same: impl Fn(&T, &T) -> bool,
) -> Option<Changes<'a, T>> {
    let mut changed = Vec::new();
    let (mut i, mut j) = (0, 0);
    let (mut last_old, mut last_new) = (None, None);
    let ascending = |last: &mut Option<&'a K>, entry: &'a T| {
        let key = key(entry)?;
        let ordered = last.is_none_or(|last| last < key);
        *last = Some(key);
        ordered.then_some(key)
    };
    while i < old.len() || j < new.len() {
        match (old.get(i), new.get(j)) {
            (Some(a), Some(b)) if Arc::ptr_eq(a, b) => {
                // The order of a shared run is checked once, on the side that is new.
                last_old = Some(ascending(&mut last_new, b)?);
                (i, j) = (i + 1, j + 1);
            }
            (Some(a), Some(b)) => {
                let order = key(a)?.cmp(key(b)?);
                if order.is_le() {
                    ascending(&mut last_old, a)?;
                    i += 1;
                }
                if order.is_ge() {
                    ascending(&mut last_new, b)?;
                    j += 1;
                }
                match order {
                    std::cmp::Ordering::Less => changed.push((Some(&**a), None)),
                    std::cmp::Ordering::Greater => changed.push((None, Some(&**b))),
                    std::cmp::Ordering::Equal if same(a, b) => {}
                    std::cmp::Ordering::Equal => changed.push((Some(&**a), Some(&**b))),
                }
            }
            (Some(a), None) => {
                ascending(&mut last_old, a)?;
                changed.push((Some(&**a), None));
                i += 1;
            }
            (None, Some(b)) => {
                ascending(&mut last_new, b)?;
                changed.push((None, Some(&**b)));
                j += 1;
            }
            (None, None) => unreachable!(),
        }
    }
    Some(changed)
}
/// The records of the scope as they are now, compared with those of a view.
pub(super) struct Current {
    pub(super) facts: Vec<Fact>,
    items: Vec<ItemId>,
    read: HashMap<usize, InventorySnapshot>,
}

/// Positions of the entries and records of the whole scope under everything that relates them.
struct Index<'a> {
    locals: &'a [Arc<LocalObservation>],
    remotes: &'a [Arc<RemoteObservation>],
    facts: &'a [Fact],
    at: HashMap<u64, usize>,
    inside: HashMap<&'a std::path::Path, Vec<usize>>,
    incarnations: HashMap<u64, Vec<usize>>,
    remote_at: HashMap<u64, usize>,
    remote_inside: HashMap<&'a RemoteId, Vec<usize>>,
    by_item: HashMap<u64, usize>,
    by_remote: HashMap<u64, Vec<usize>>,
    by_path: HashMap<u64, Vec<usize>>,
    by_parent: HashMap<u64, Vec<usize>>,
    by_baseline_parent: HashMap<u64, Vec<usize>>,
    by_identity: HashMap<u64, Vec<usize>>,
    /// Files renamed from each path.
    renamed_from: HashMap<u64, Vec<usize>>,
    /// Records of files that are nowhere while their folder is at another place, each with the
    /// record of that folder and the path the file would have there.
    adrift: Vec<(usize, usize, u64)>,
    /// Records at a folder that is neither recorded nor here, so nothing leads to them.
    loose: Vec<usize>,
    root: &'a RemoteId,
}

fn found(map: &HashMap<u64, Vec<usize>>, key: u64) -> impl Iterator<Item = usize> + '_ {
    map.get(&key).into_iter().flatten().copied()
}

impl<'a> Index<'a> {
    fn new(
        locals: &'a [Arc<LocalObservation>],
        remotes: &'a [Arc<RemoteObservation>],
        facts: &'a [Fact],
        root: &'a RemoteId,
    ) -> Self {
        let mut index = Self {
            locals,
            remotes,
            facts,
            root,
            loose: Vec::new(),
            adrift: Vec::new(),
            renamed_from: HashMap::new(),
            at: HashMap::with_capacity(locals.len()),
            inside: HashMap::new(),
            incarnations: HashMap::with_capacity(locals.len()),
            remote_at: HashMap::with_capacity(remotes.len()),
            remote_inside: HashMap::new(),
            by_item: HashMap::with_capacity(facts.len()),
            by_remote: HashMap::with_capacity(facts.len()),
            by_path: HashMap::with_capacity(facts.len()),
            by_parent: HashMap::new(),
            by_baseline_parent: HashMap::new(),
            by_identity: HashMap::with_capacity(facts.len()),
        };
        for (position, entry) in locals.iter().enumerate() {
            if let Some(path) = &entry.path {
                index.at.insert(digest(path), position);
                if let Some(parent) = path.parent() {
                    index.inside.entry(parent).or_default().push(position);
                }
            }
            for origin in entry.origins.iter().flat_map(|origins| origins.iter()) {
                let renamed = index.renamed_from.entry(digest(origin)).or_default();
                renamed.push(position);
            }
            if identity_key(&entry.identity).is_some() {
                index
                    .incarnations
                    .entry(identity_digest(&entry.identity))
                    .or_default()
                    .push(position);
            }
        }
        for (position, entry) in remotes.iter().enumerate() {
            if let Some(id) = &entry.remote_id {
                index.remote_at.insert(digest(id), position);
            }
            if let Evidence::Known(parents) = &entry.parents {
                for parent in parents {
                    index
                        .remote_inside
                        .entry(parent)
                        .or_default()
                        .push(position);
                }
            }
        }
        for (position, fact) in facts.iter().enumerate().filter(|(_, fact)| !fact.ignored) {
            index.by_item.insert(fact.item, position);
            let add = |map: &mut HashMap<u64, Vec<usize>>, key: u64| {
                if key != 0 {
                    map.entry(key).or_default().push(position);
                }
            };
            add(&mut index.by_remote, fact.remote);
            add(&mut index.by_path, fact.path);
            if fact.baseline_path != fact.path {
                add(&mut index.by_path, fact.baseline_path);
            }
            add(&mut index.by_parent, fact.parent);
            add(&mut index.by_baseline_parent, fact.baseline_parent);
            add(&mut index.by_identity, fact.identity);
        }
        let top = digest(std::path::Path::new(""));
        let recorded: HashSet<u64> = facts.iter().map(|fact| fact.path).collect();
        for (position, fact) in facts.iter().enumerate().filter(|(_, fact)| !fact.ignored) {
            let known = [0, top].contains(&fact.parent)
                || recorded.contains(&fact.parent)
                || index.at.contains_key(&fact.parent);
            if !known {
                index.loose.push(position);
            }
        }
        index
    }

    /// Records of files that are nowhere while their folder was found at another place, with the
    /// record of the folder and that place.
    fn left_by_folder(&self) -> Vec<(usize, usize, &'a std::path::Path)> {
        let lost = |fact: &Fact| {
            !fact.ignored
                && !fact.directory
                && !fact.tombstone
                && fact.identity != 0
                && !self.at.contains_key(&fact.path)
                && !found(&self.incarnations, fact.identity).any(|position| {
                    let now = birth(&self.locals[position].identity);
                    now == 0 || fact.birth == 0 || now == fact.birth
                })
        };
        let records = self.facts.iter().enumerate();
        records
            .filter(|(_, fact)| lost(fact))
            .filter_map(|(position, fact)| {
                let folder = found(&self.by_remote, fact.baseline_parent).next()?;
                let entry = found(&self.incarnations, self.facts[folder].identity).next()?;
                let path = self.locals[entry].path.as_deref()?;
                (digest(path) != fact.parent).then_some((position, folder, path))
            })
            .collect()
    }

    /// Records placed anywhere below a folder.
    fn recorded_below(&self, folder: u64) -> HashSet<usize> {
        let mut all = HashSet::new();
        let mut next = vec![folder];
        while let Some(folder) = next.pop() {
            for position in found(&self.by_parent, folder) {
                if all.insert(position) {
                    next.push(self.facts[position].path);
                }
            }
        }
        all
    }

    fn children(&self, folder: &std::path::Path) -> impl Iterator<Item = usize> + '_ {
        self.inside.get(folder).into_iter().flatten().copied()
    }

    fn remote_children(&self, folder: &RemoteId) -> impl Iterator<Item = usize> + '_ {
        self.remote_inside
            .get(folder)
            .into_iter()
            .flatten()
            .copied()
    }

    /// Remote folders whose projected place is `folder`.
    fn projected_at(&self, folder: &std::path::Path) -> Vec<&'a RemoteId> {
        let mut found = vec![self.root];
        for name in folder.iter() {
            let Some(name) = name.to_str() else {
                return Vec::new();
            };
            found = found
                .into_iter()
                .flat_map(|parent| self.named(parent, name))
                .filter_map(|position| self.remotes[position].remote_id.as_ref())
                .collect();
        }
        found
    }

    /// Items of a remote folder that may take `name` here, as content or as a placeholder.
    fn named<'s>(&'s self, folder: &RemoteId, name: &'s str) -> impl Iterator<Item = usize> + 's {
        self.remote_children(folder).filter(move |position| {
            names(&self.remotes[*position])
                .into_iter()
                .flatten()
                .any(|projected| projected == name)
        })
    }

    /// Where a remote folder is projected, unless something above it cannot be named here.
    fn projection(&self, folder: &RemoteId) -> Option<Path> {
        let mut names_below = Vec::new();
        let mut current = folder;
        while current != self.root {
            let entry = &self.remotes[*self.remote_at.get(&digest(current))?];
            let Evidence::Known(parents) = &entry.parents else {
                return None;
            };
            names_below.push(names(entry)[0].clone()?);
            if names_below.len() > self.remotes.len() {
                return None;
            }
            current = parents.first()?;
        }
        Some(names_below.iter().rev().collect())
    }

    /// Local folders and remote folders that stand for one another, for all of both sets.
    fn pair(&self, local: &mut BTreeSet<Path>, remote: &mut BTreeSet<RemoteId>) {
        let mut paths: Vec<_> = local.iter().cloned().collect();
        let mut ids: Vec<_> = remote.iter().cloned().collect();
        while !paths.is_empty() || !ids.is_empty() {
            for path in std::mem::take(&mut paths) {
                let entry = self.at.get(&digest(&path)).map(|p| &self.locals[*p]);
                let bound = found(&self.by_path, digest(&path)).chain(found(
                    &self.by_identity,
                    entry.map_or(0, |entry| identity_digest(&entry.identity)),
                ));
                let bound = bound
                    .filter_map(|record| self.remote_at.get(&self.facts[record].remote))
                    .filter_map(|position| self.remotes[*position].remote_id.as_ref());
                for id in bound.chain(self.projected_at(&path)) {
                    if remote.insert(id.clone()) {
                        ids.push(id.clone());
                    }
                }
            }
            for id in std::mem::take(&mut ids) {
                let entries = found(&self.by_remote, digest(&id)).flat_map(|record| {
                    let fact = &self.facts[record];
                    self.at
                        .get(&fact.path)
                        .copied()
                        .into_iter()
                        .chain(found(&self.incarnations, fact.identity))
                });
                let entries = entries.filter_map(|position| self.locals[position].path.clone());
                for path in entries.chain(self.projection(&id)) {
                    if local.insert(path.clone()) {
                        paths.push(path);
                    }
                }
            }
        }
    }
}

/// Names a remote item can have here: its content, and its placeholder.
fn names(entry: &RemoteObservation) -> [Option<String>; 2] {
    let (Evidence::Known(name), Evidence::Known(mime)) = (&entry.name, &entry.mime_type) else {
        return [None, None];
    };
    [false, true].map(|deferred| crate::placeholder::local_name(name, mime, deferred))
}

/// A growing set of positions with the ones still to be followed.
#[derive(Default)]
struct Reach {
    all: HashSet<usize>,
    next: Vec<usize>,
}
impl Reach {
    fn add(&mut self, positions: impl IntoIterator<Item = usize>) {
        for position in positions {
            if self.all.insert(position) {
                self.next.push(position);
            }
        }
    }
    fn take(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.next)
    }
    fn sorted(&self) -> Vec<usize> {
        let mut all: Vec<_> = self.all.iter().copied().collect();
        all.sort_unstable();
        all
    }
}

/// The Files of a region, and which Files of an earlier view they replace.
pub(super) struct Region {
    pub(super) files: Vec<Arc<File>>,
    items: HashSet<u64>,
    remotes: HashSet<u64>,
    paths: HashSet<u64>,
}

impl Region {
    fn holds(&self, file: &File) -> bool {
        match (&file.identity.item_id, &file.identity.remote_id) {
            (Some(item), _) => self.items.contains(&digest(item)),
            (None, Some(remote)) => self.remotes.contains(&digest(remote)),
            (None, None) => file
                .local
                .path
                .as_ref()
                .is_some_and(|path| self.paths.contains(&digest(path))),
        }
    }

    /// Puts the Files of the region in the place of theirs in an earlier view.
    pub(super) fn update(&self, view: &mut Vec<Arc<File>>) {
        view.retain(|file| !self.holds(file));
        view.extend(self.files.iter().cloned());
        super::capture::sort(view);
    }

    /// Keeps the destinations of `facts` as the Files of the region have them.
    pub(super) fn settle(&self, facts: &mut Facts, observed: impl Fn(&Path) -> bool) {
        facts
            .destinations
            .retain(|remote, _| !self.remotes.contains(remote));
        let files = self.files.iter().map(Arc::as_ref);
        facts.destinations.extend(destinations(files, observed));
        facts.trading.retain(|item| !self.items.contains(item));
        facts
            .trading
            .extend(trading(self.files.iter().map(Arc::as_ref)));
    }
}

fn locals(capture: &ScopeCapture) -> Option<&[Arc<LocalObservation>]> {
    match &capture.entries {
        CaptureEntries::Local(entries) => Some(entries),
        CaptureEntries::Remote(_) => None,
    }
}
fn remotes(capture: &ScopeCapture) -> Option<&[Arc<RemoteObservation>]> {
    match &capture.entries {
        CaptureEntries::Remote(entries) => Some(entries),
        CaptureEntries::Local(_) => None,
    }
}

impl Seeds {
    /// Adds what differs between two captures of one source. Returns whether the reach of
    /// every change is bounded.
    pub(super) fn captures(&mut self, old: &ScopeCapture, new: &ScopeCapture) -> bool {
        if let (Some(old), Some(new)) = (locals(old), locals(new)) {
            let Some(changed) = changes(
                old,
                new,
                |entry| entry.path.as_deref(),
                LocalObservation::same_evidence,
            ) else {
                return false;
            };
            for (old, new) in changed {
                self.local(old, new);
            }
            return true;
        }
        let (Some(old), Some(new)) = (remotes(old), remotes(new)) else {
            return false;
        };
        let Some(changed) = changes(
            old,
            new,
            |entry| entry.remote_id.as_ref(),
            RemoteObservation::same_evidence,
        ) else {
            return false;
        };
        let mut folders = HashSet::new();
        if changed
            .iter()
            .any(|(old, new)| old.is_none() && new.is_some_and(|new| !leaf(new)))
        {
            // Folders that held something before they were known themselves.
            folders.extend(
                old.iter()
                    .filter_map(|entry| match &entry.parents {
                        Evidence::Known(parents) => Some(parents),
                        _ => None,
                    })
                    .flatten(),
            );
        }
        changed
            .into_iter()
            .all(|(old, new)| self.remote(old, new, |id| !folders.contains(id)))
    }
}

impl Context {
    fn scope(&self) -> InventoryScopeQuery {
        InventoryScopeQuery {
            account_id: self.config.account_id.clone(),
            sync_root_id: self.config.sync_root_id.clone(),
        }
    }

    fn read_records(
        &self,
        items: impl IntoIterator<Item = ItemId>,
    ) -> Result<Vec<InventorySnapshot>, ContextError> {
        self.inventory
            .records(&self.scope(), items)
            .map_err(|_| ContextError::InventoryUnavailable)
    }

    /// The records of the scope now. Only those written since `facts` are read, and what they
    /// changed is added to `seeds`. `None` when a record of `facts` is gone.
    pub(super) fn current_records(
        &self,
        facts: &Facts,
        seeds: &mut Seeds,
    ) -> Result<Option<Current>, ContextError> {
        let rows = self
            .inventory
            .revisions(&self.scope())
            .map_err(|_| ContextError::InventoryUnavailable)?;
        let mut current = Current {
            facts: Vec::with_capacity(rows.len()),
            items: Vec::with_capacity(rows.len()),
            read: HashMap::new(),
        };
        let mut old = facts.records.iter().peekable();
        for (position, (item, revision)) in rows.into_iter().enumerate() {
            let known = old.next_if(|fact| fact.item == digest(&item));
            let fact = match known {
                Some(known) if known.revision == revision => *known,
                _ => {
                    let Some(mut record) = self.read_records([item.clone()])?.pop() else {
                        return Ok(None);
                    };
                    let left_out = record
                        .local_path
                        .as_deref()
                        .is_some_and(crate::projections::libreoffice_lock_path)
                        || self.leaves_out(&record);
                    if left_out {
                        let fact = Fact::ignored(&item, record.revision);
                        if known.is_some_and(|known| !known.ignored) {
                            seeds.record(known, &fact, None);
                        }
                        fact
                    } else {
                        super::capture::validate_stored_paths(&record)?;
                        record.pending_operations =
                            analysis_operations(std::mem::take(&mut record.pending_operations));
                        let fact = Fact::new(&record);
                        seeds.record(known, &fact, Some(&record));
                        current.read.insert(position, record);
                        fact
                    }
                }
            };
            current.facts.push(fact);
            current.items.push(item);
        }
        Ok(old.next().is_none().then_some(current))
    }

    /// The Files that `seeds` can reach, equal to those of the whole scope. `None` when only a
    /// complete assembly can tell.
    pub(super) fn assemble_region(
        &self,
        captures: &Captures,
        mut seeds: Seeds,
        current: &mut Current,
    ) -> Result<Option<Region>, ContextError> {
        let (Some(local), Some(remote)) = (&captures.local, &captures.remote) else {
            return Ok(None);
        };
        let (Some(local_entries), Some(remote_entries)) = (locals(local), remotes(remote)) else {
            return Ok(None);
        };
        let facts = std::mem::take(&mut current.facts);
        let mut index = Index::new(
            local_entries,
            remote_entries,
            &facts,
            &self.config.remote_root_id,
        );
        let left = index.left_by_folder();
        self.fetch(current, left.iter().map(|(record, ..)| *record))?;
        for (record, folder, path) in left {
            let old = current.read[&record].local_path.as_ref();
            if let Some(name) = old.and_then(|path| path.file_name()) {
                index
                    .adrift
                    .push((record, folder, digest(&path.join(name))));
            }
        }
        let reached = self.reach(&index, &mut seeds, current);
        let Some((locals, remotes, records, members)) = reached? else {
            current.facts = facts;
            return Ok(None);
        };
        let part = Captures {
            local: Some(ScopeCapture {
                entries: CaptureEntries::Local(Arc::new(
                    locals.iter().map(|p| local_entries[*p].clone()).collect(),
                )),
                ..local.clone()
            }),
            remote: Some(ScopeCapture {
                entries: CaptureEntries::Remote(Arc::new(
                    remotes.iter().map(|p| remote_entries[*p].clone()).collect(),
                )),
                ..remote.clone()
            }),
            ..Default::default()
        };
        // The records are lent to the assembly, which reads them as one list.
        let snapshots: Vec<_> = records
            .iter()
            .filter_map(|position| current.read.remove(position))
            .collect();
        let files = self.assemble(&part, &snapshots, None, Trace::default());
        current.read.extend(records.into_iter().zip(snapshots));
        current.facts = facts;
        let mut region = Region {
            files: Vec::new(),
            ..members
        };
        region.files = files?
            .into_iter()
            .filter(|file| region.holds(file))
            .map(Arc::new)
            .collect();
        Ok(Some(region))
    }

    /// Positions of the entries and records the Files reached by `seeds` read, and which Files
    /// those are.
    #[allow(clippy::type_complexity)]
    fn reach(
        &self,
        index: &Index<'_>,
        seeds: &mut Seeds,
        current: &mut Current,
    ) -> Result<Option<(Vec<usize>, Vec<usize>, Vec<usize>, Region)>, ContextError> {
        let limit =
            SMALLEST_LIMIT.max((index.locals.len() + index.remotes.len() + index.facts.len()) / 2);
        let parents = |position: usize| match &index.remotes[position].parents {
            Evidence::Known(parents) => parents.as_slice(),
            _ => &[],
        };
        let folder_of = |position: usize| {
            let path = index.locals[position].path.as_ref();
            path.and_then(|path| path.parent())
                .map(std::path::Path::to_path_buf)
        };
        // A changed record can decide the names and associations of its whole folder.
        for item in &seeds.beside {
            let Some(record) = index.by_item.get(item) else {
                continue;
            };
            let fact = &index.facts[*record];
            if let Some(position) = index.remote_at.get(&fact.remote) {
                seeds
                    .remote_folders
                    .extend(parents(*position).iter().cloned());
                if fact.directory {
                    seeds
                        .remote_folders
                        .extend(index.remotes[*position].remote_id.clone());
                }
            }
        }
        // A folder whose record moved no longer answers for what is at its old place.
        for path in &seeds.path_digests {
            if let Some(entry) = index.at.get(path).map(|p| &index.locals[*p]) {
                if entry.kind == Evidence::Known(FileKind::Directory) && !seeds.beside.is_empty() {
                    seeds.folders.extend(entry.path.clone());
                }
            }
        }
        // What a vanished folder held still names it for as long as it is nowhere else.
        let mut left = Vec::new();
        for identity in &seeds.moved {
            for record in found(&index.by_identity, *identity) {
                let fact = &index.facts[record];
                left.extend(found(&index.by_parent, fact.path));
                if let Some(position) = index.remote_at.get(&fact.remote) {
                    seeds
                        .remote_folders
                        .extend(index.remotes[*position].remote_id.clone());
                }
            }
        }
        for folder in &seeds.left_remote {
            left.extend(found(&index.by_remote, *folder));
            if let Some(position) = index.remote_at.get(folder) {
                seeds
                    .remote_folders
                    .extend(index.remotes[*position].remote_id.clone());
            }
        }
        index.pair(&mut seeds.folders, &mut seeds.remote_folders);

        let (mut locals, mut remotes, mut records) =
            (Reach::default(), Reach::default(), Reach::default());
        records.add(left);
        let path_digests: Vec<_> = seeds
            .paths
            .iter()
            .chain(&seeds.folders)
            .map(digest)
            .chain(seeds.path_digests.iter().copied())
            .collect();
        for path in path_digests {
            locals.add(index.at.get(&path).copied());
            records.add(found(&index.by_path, path));
            locals.add(found(&index.renamed_from, path));
            // The record may have been represented by what was there.
            let adrift = index.adrift.iter().filter(|adrift| adrift.2 == path);
            records.add(adrift.map(|(record, _, _)| *record));
        }
        for identity in &seeds.identities {
            locals.add(found(&index.incarnations, *identity));
            records.add(found(&index.by_identity, *identity));
        }
        for folder in &seeds.folders {
            locals.add(index.children(folder));
            records.add(found(&index.by_parent, digest(folder)));
        }
        let mut inside: BTreeMap<&std::path::Path, Vec<&str>> = BTreeMap::new();
        for path in &seeds.paths {
            if let (Some(folder), Some(name)) = (path.parent(), path.file_name()) {
                inside.entry(folder).or_default().extend(name.to_str());
            }
        }
        for (folder, names) in inside {
            let mut here = (BTreeSet::from([folder.to_path_buf()]), BTreeSet::new());
            index.pair(&mut here.0, &mut here.1);
            for folder in &here.1 {
                for name in &names {
                    remotes.add(index.named(folder, name));
                }
            }
        }
        for folder in &seeds.remote_folders {
            remotes.add(index.remote_at.get(&digest(folder)).copied());
            remotes.add(index.remote_children(folder));
            records.add(found(&index.by_remote, digest(folder)));
        }
        let changed = seeds.remotes.iter().map(digest);
        for remote in changed.chain(seeds.remote_digests.iter().copied()) {
            let Some(position) = index.remote_at.get(&remote).copied() else {
                if found(&index.by_remote, remote).next().is_some() {
                    return Ok(None);
                }
                continue;
            };
            remotes.add([position]);
            // What is at its projected place, or takes the same one, compares itself with it.
            for folder in parents(position).iter().filter_map(|p| index.projection(p)) {
                let beside = index.projected_at(&folder);
                for name in names(&index.remotes[position]).into_iter().flatten() {
                    for folder in &beside {
                        remotes.add(index.named(folder, &name));
                    }
                    let path = digest(&folder.join(name));
                    locals.add(index.at.get(&path).copied());
                    records.add(found(&index.by_path, path));
                }
            }
        }
        for item in &seeds.items {
            records.add(index.by_item.get(item).copied());
        }
        self.join(index, &mut locals, &mut remotes, &mut records);
        let mut above_items: BTreeSet<Path> = BTreeSet::new();
        for folder in &seeds.left {
            if *folder == 0 || *folder == digest(std::path::Path::new("")) {
                continue;
            }
            let entry = index.at.get(folder).map(|p| &index.locals[*p]);
            let path = match entry.and_then(|entry| entry.path.clone()) {
                Some(path) => path,
                None => {
                    let record = found(&index.by_path, *folder)
                        .find(|record| index.facts[*record].path == *folder);
                    let Some(record) = record else {
                        return Ok(None);
                    };
                    self.fetch(current, [record])?;
                    current.read[&record].local_path.clone().unwrap_or_default()
                }
            };
            above_items.insert(path);
        }
        // A deleted item can hold back the deletion of the folders above it.
        for record in records.sorted() {
            let fact = &index.facts[record];
            if !fact.tombstone && !seeds.items.contains(&fact.item) {
                continue;
            }
            remotes.add(index.remote_at.get(&fact.baseline_parent).copied());
            records.add(found(&index.by_remote, fact.baseline_parent));
            self.fetch(current, [record])?;
            let path = current.read[&record].local_path.as_ref();
            above_items.extend(path.and_then(|path| path.parent()).map(Path::from));
        }
        let above_items: BTreeSet<_> = above_items
            .iter()
            .flat_map(|path| path.ancestors())
            .filter(|above| !above.as_os_str().is_empty())
            .collect();
        for above in above_items {
            if index.children(above).next().is_none() {
                locals.add(index.at.get(&digest(above)).copied());
                records.add(found(&index.by_path, digest(above)));
            }
        }
        self.join(index, &mut locals, &mut remotes, &mut records);
        if locals.all.len() + remotes.all.len() + records.all.len() > limit {
            return Ok(None);
        }
        let members = Region {
            files: Vec::new(),
            items: records.all.iter().map(|p| index.facts[*p].item).collect(),
            remotes: remotes
                .all
                .iter()
                .filter_map(|p| index.remotes[*p].remote_id.as_ref())
                .map(digest)
                .chain(seeds.remotes.iter().map(digest))
                .collect(),
            paths: locals
                .all
                .iter()
                .filter_map(|p| index.locals[*p].path.as_ref())
                .chain(&seeds.paths)
                .map(digest)
                .collect(),
        };

        // From here on, everything the members read, which is not assembled for itself.
        self.fetch(current, records.sorted())?;
        let mut folders: BTreeSet<Path> = locals.all.iter().filter_map(|p| folder_of(*p)).collect();
        let mut remote_folders: BTreeSet<RemoteId> = remotes
            .all
            .iter()
            .flat_map(|position| parents(*position).iter().cloned())
            .collect();
        for record in &records.all {
            let record = &current.read[record];
            let baseline = record.baseline.local.as_ref();
            let paths = [
                record.local_path.as_ref(),
                baseline.and_then(|local| local.path.as_ref()),
            ];
            folders.extend(
                paths
                    .into_iter()
                    .flatten()
                    .filter_map(|path| path.parent())
                    .map(std::path::Path::to_path_buf),
            );
            if let Some(Evidence::Known(parent)) = baseline.map(|local| &local.parent) {
                folders.insert(parent.clone());
            }
        }
        index.pair(&mut folders, &mut remote_folders);
        if index.loose.len() > limit {
            return Ok(None);
        }
        self.fetch(current, index.loose.iter().copied())?;
        let below = Self::below(index, &locals, &remotes, &records, current);
        for folder in &folders {
            locals.add(index.children(folder));
            for above in folder.ancestors() {
                locals.add(index.at.get(&digest(above)).copied());
                records.add(found(&index.by_path, digest(above)));
            }
        }
        for folder in &remote_folders {
            remotes.add(index.remote_at.get(&digest(folder)).copied());
            remotes.add(index.remote_children(folder));
            records.add(found(&index.by_remote, digest(folder)));
        }
        locals.add(below.0);
        remotes.add(below.1);
        records.add(below.2);
        self.join(index, &mut locals, &mut remotes, &mut records);
        // The place of a remote item needs every folder above it.
        let mut above = remotes.sorted();
        while let Some(position) = above.pop() {
            for parent in parents(position) {
                let Some(parent) = index.remote_at.get(&digest(parent)).copied() else {
                    continue;
                };
                if remotes.all.insert(parent) {
                    above.push(parent);
                }
            }
        }
        for position in remotes.sorted() {
            let id = index.remotes[position].remote_id.as_ref().map_or(0, digest);
            records.add(found(&index.by_remote, id));
        }
        self.join(index, &mut locals, &mut remotes, &mut records);
        if locals.all.len() + remotes.all.len() + records.all.len() > limit {
            return Ok(None);
        }
        // An absent remote item of a record makes the evidence of the whole scope incomplete.
        if records.all.iter().any(|position| {
            let remote = index.facts[*position].remote;
            remote != 0 && !index.remote_at.contains_key(&remote)
        }) {
            return Ok(None);
        }
        let records = records.sorted();
        self.fetch(current, records.iter().copied())?;
        Ok(Some((locals.sorted(), remotes.sorted(), records, members)))
    }

    /// Follows every entry to its records and every record to its entries.
    fn join(
        &self,
        index: &Index<'_>,
        locals: &mut Reach,
        remotes: &mut Reach,
        records: &mut Reach,
    ) {
        loop {
            let (local, remote, record) = (locals.take(), remotes.take(), records.take());
            if local.is_empty() && remote.is_empty() && record.is_empty() {
                return;
            }
            for position in local {
                let entry = &index.locals[position];
                let path = entry.path.as_ref().map_or(0, digest);
                records.add(found(&index.by_path, path));
                for origin in entry.origins.iter().flat_map(|origins| origins.iter()) {
                    records.add(found(&index.by_path, digest(origin)));
                }
                for (record, folder, _) in index.adrift.iter().filter(|adrift| adrift.2 == path) {
                    records.add([*record, *folder]);
                }
                records.add(found(&index.by_identity, identity_digest(&entry.identity)));
                locals.add(found(&index.incarnations, identity_digest(&entry.identity)));
            }
            for position in remote {
                let id = index.remotes[position].remote_id.as_ref().map_or(0, digest);
                records.add(found(&index.by_remote, id));
            }
            for position in record {
                let fact = &index.facts[position];
                locals.add(index.at.get(&fact.path).copied());
                locals.add(found(&index.renamed_from, fact.path));
                for (_, folder, path) in index.adrift.iter().filter(|adrift| adrift.0 == position) {
                    locals.add(index.at.get(path).copied());
                    records.add([*folder]);
                }
                locals.add(found(&index.incarnations, fact.identity));
                remotes.add(index.remote_at.get(&fact.remote).copied());
                records.add(found(&index.by_identity, fact.identity));
                records.add(found(&index.by_path, fact.path));
                records.add(found(&index.by_remote, fact.remote));
            }
        }
    }

    /// What decides whether each folder among the members still holds something: one entry
    /// inside it settles that, and without one everything recorded or remote below it counts.
    #[allow(clippy::type_complexity)]
    fn below(
        index: &Index<'_>,
        locals: &Reach,
        remotes: &Reach,
        records: &Reach,
        current: &Current,
    ) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
        let mut below = (Vec::new(), Vec::new(), Vec::new());
        let mut paths: BTreeSet<Path> = BTreeSet::new();
        let mut ids: BTreeSet<RemoteId> = BTreeSet::new();
        for position in &locals.all {
            let entry = &index.locals[*position];
            if entry.kind == Evidence::Known(FileKind::Directory) {
                paths.extend(entry.path.clone());
            }
        }
        for position in &records.all {
            if index.facts[*position].directory {
                let record = &current.read[position];
                paths.extend(record.local_path.clone());
                ids.extend(record.identity.remote_id.clone());
            }
        }
        for position in &remotes.all {
            let entry = &index.remotes[*position];
            if !leaf(entry) {
                ids.extend(entry.remote_id.clone());
            }
        }
        for path in paths.iter().filter(|path| !path.as_os_str().is_empty()) {
            if let Some(child) = index.children(path).next() {
                below.0.push(child);
                continue;
            }
            below.2.extend(index.recorded_below(digest(path)));
            for loose in &index.loose {
                let inside = current
                    .read
                    .get(loose)
                    .and_then(|record| record.local_path.as_ref());
                if inside.is_some_and(|inside| inside.starts_with(path)) {
                    below.2.push(*loose);
                    below
                        .2
                        .extend(index.recorded_below(index.facts[*loose].path));
                }
            }
        }
        for id in ids {
            let mut here = (BTreeSet::new(), BTreeSet::from([id.clone()]));
            index.pair(&mut here.0, &mut here.1);
            // An item that is not here answers for its last place.
            here.0.extend(
                found(&index.by_remote, digest(&id))
                    .filter_map(|record| current.read.get(&record)?.local_path.clone()),
            );
            if !here.0.is_empty()
                && here
                    .0
                    .iter()
                    .all(|path| index.children(path).next().is_some())
            {
                continue;
            }
            below.1.extend(index.remote_children(&id));
            below
                .2
                .extend(found(&index.by_baseline_parent, digest(&id)));
        }
        below
    }

    /// Reads the records at `positions` that were not read yet.
    fn fetch(
        &self,
        current: &mut Current,
        positions: impl IntoIterator<Item = usize>,
    ) -> Result<(), ContextError> {
        let missing: Vec<_> = positions
            .into_iter()
            .filter(|position| !current.read.contains_key(position))
            .collect();
        let items: Vec<_> = missing.iter().map(|p| current.items[*p].clone()).collect();
        let records = self.read_records(items)?;
        if records.len() != missing.len() {
            return Err(ContextError::InventoryUnavailable);
        }
        for (position, mut record) in missing.into_iter().zip(records) {
            super::capture::validate_stored_paths(&record)?;
            record.pending_operations = analysis_operations(record.pending_operations);
            current.read.insert(position, record);
        }
        Ok(())
    }
}
