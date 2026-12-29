//! Random changes of a small scope. Every round that builds a part of it is compared by the
//! Context itself with the assembly of all of it; see `Context::verify_part`.
use super::{
    capture_tests::{local, remote, round},
    tests::context,
    *,
};
use crate::{
    detectors::observation::models::{CaptureEntries, ObservationScope, ScopeCapture},
    inventory::models::*,
    models::{Id, ItemId, RemoteId},
};

use std::collections::{BTreeMap, BTreeSet};

/// A small deterministic generator (xorshift64*), so that a failure names its seed.
struct Random(u64);
impl Random {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % below
    }
    fn one_in(&mut self, chance: usize) -> bool {
        self.next(chance) == 0
    }
    fn pick<'a, T>(&mut self, values: &'a [T]) -> Option<&'a T> {
        (!values.is_empty()).then(|| &values[self.next(values.len())])
    }
}

const NAMES: [&str; 6] = ["a", "b", "c", "same", "a.dsync", "b.dsgdoc"];

/// Both replicas and what was recorded about them.
struct World {
    random: Random,
    locals: BTreeMap<Path, LocalObservation>,
    remotes: BTreeMap<RemoteId, RemoteObservation>,
    recorded: Vec<(FileIdentity, u64)>,
    inode: u64,
    remote_id: u64,
    generation: u64,
}

impl World {
    fn new(seed: u64) -> Self {
        Self {
            random: Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
            locals: BTreeMap::new(),
            remotes: BTreeMap::new(),
            recorded: Vec::new(),
            inode: 100,
            remote_id: 0,
            generation: 0,
        }
    }

    fn name(&mut self) -> &'static str {
        self.random.pick(&NAMES).unwrap()
    }

    fn local_folder(&mut self) -> Path {
        let folders: Vec<_> = self
            .locals
            .iter()
            .filter(|(path, entry)| is_folder(entry) && path.components().count() < 4)
            .map(|(path, _)| path.clone())
            .chain([Path::new()])
            .collect();
        self.random.pick(&folders).unwrap().clone()
    }

    fn remote_folder(&mut self) -> RemoteId {
        let folders: Vec<_> = self
            .remotes
            .values()
            .filter(|entry| is_remote_folder(entry))
            .filter_map(|entry| entry.remote_id.clone())
            .chain([RemoteId("drive-root".into())])
            .collect();
        self.random.pick(&folders).unwrap().clone()
    }

    fn any_local(&mut self) -> Option<Path> {
        let paths: Vec<_> = self.locals.keys().cloned().collect();
        self.random.pick(&paths).cloned()
    }

    fn any_remote(&mut self) -> Option<RemoteId> {
        let ids: Vec<_> = self.remotes.keys().cloned().collect();
        self.random.pick(&ids).cloned()
    }

    fn change_local(&mut self) {
        match self.random.next(9) {
            0 | 1 => {
                let path = self.local_folder().join(self.name());
                if self.locals.contains_key(&path) {
                    return;
                }
                // A file system gives a freed inode to the next file.
                if !self.random.one_in(4) {
                    self.inode += 1;
                }
                let inode = self.inode;
                if self.locals.values().any(|entry| inode_of(entry) == inode) {
                    return;
                }
                let folder = self.random.one_in(2);
                let entry = local(path.to_str().unwrap(), inode, folder);
                self.locals.insert(path, entry);
            }
            2 => {
                let Some(path) = self.any_local() else { return };
                let entry = self.locals.get_mut(&path).unwrap();
                if !is_folder(entry) {
                    let content = self.random.next(3);
                    entry.size = Evidence::Known(content as u64 + 7);
                    entry.checksum = checksum(content);
                }
            }
            3 => {
                // Saving replaces the file, which may be moved before it is seen in place.
                let Some(from) = self.any_local() else { return };
                let to = match self.random.one_in(2) {
                    true => from.clone(),
                    false => self.local_folder().join(self.name()),
                };
                if is_folder(&self.locals[&from]) || self.locals.contains_key(&to) && to != from {
                    return;
                }
                self.locals.remove(&from);
                self.inode += 1;
                let mut entry = local(to.to_str().unwrap(), self.inode, false);
                if to != from && !self.random.one_in(4) {
                    entry.origins = Some([from].into());
                }
                self.locals.insert(to, entry);
            }
            4 | 5 => {
                let Some(from) = self.any_local() else { return };
                let to = self.local_folder().join(self.name());
                if to.starts_with(&from) || self.locals.contains_key(&to) {
                    return;
                }
                self.relocate(&from, &to);
            }
            6 => {
                // Two items get each other's place before they are seen anywhere else.
                let (Some(one), Some(other)) = (self.any_local(), self.any_local()) else {
                    return;
                };
                if one.starts_with(&other) || other.starts_with(&one) {
                    return;
                }
                let between = Path::from("between");
                self.relocate(&one, &between);
                self.relocate(&other, &one);
                self.relocate(&between, &other);
            }
            _ => {
                let Some(gone) = self.any_local() else { return };
                self.locals.retain(|path, _| !path.starts_with(&gone));
            }
        }
    }

    fn relocate(&mut self, from: &Path, to: &Path) {
        let moved: Vec<_> = self
            .locals
            .keys()
            .filter(|path| path.starts_with(from))
            .cloned()
            .collect();
        for path in moved {
            let mut entry = self.locals.remove(&path).unwrap();
            let below = path.strip_prefix(from).unwrap();
            let path = match below.as_os_str().is_empty() {
                true => to.clone(),
                false => to.join(below),
            };
            let place = local(path.to_str().unwrap(), 0, false);
            (entry.path, entry.parent, entry.name) = (place.path, place.parent, place.name);
            self.locals.insert(path, entry);
        }
    }

    fn change_remote(&mut self) {
        match self.random.next(6) {
            0 | 1 => {
                self.remote_id += 1;
                let id = format!("r{}", (self.remote_id * 7919) % 1000);
                let (name, parent) = (self.name(), self.remote_folder());
                let mut entry = remote(&id, name, &parent.0, self.random.one_in(2));
                if !is_remote_folder(&entry) && self.random.one_in(3) {
                    entry.mime_type =
                        Evidence::Known("application/vnd.google-apps.document".into());
                    (entry.size, entry.checksum) =
                        (Evidence::NotApplicable, Evidence::NotApplicable);
                }
                self.remotes.insert(RemoteId(id), entry);
            }
            2 => {
                let Some(id) = self.any_remote() else { return };
                let entry = self.remotes.get_mut(&id).unwrap();
                entry.version = Evidence::Known(self.random.next(9) as u64);
                if !is_remote_folder(entry) {
                    let content = self.random.next(3);
                    entry.size = Evidence::Known(content as u64 + 7);
                    entry.checksum = checksum(content);
                }
            }
            3 | 4 => {
                let Some(id) = self.any_remote() else { return };
                let (name, parent) = (self.name(), self.remote_folder());
                if self.random.one_in(2) {
                    self.remotes.get_mut(&id).unwrap().name = Evidence::Known(name.into());
                } else if !self.inside(&parent, &id) {
                    self.remotes.get_mut(&id).unwrap().parents = Evidence::Known(vec![parent]);
                }
            }
            _ => {
                let Some(gone) = self.any_remote() else {
                    return;
                };
                let below: Vec<_> = self
                    .remotes
                    .keys()
                    .filter(|id| self.inside(id, &gone))
                    .cloned()
                    .collect();
                // A probe can still tell what became of an item that is gone.
                let probed = self.random.one_in(2);
                for id in below {
                    if probed {
                        let entry = self.remotes.get_mut(&id).unwrap();
                        entry.state = FileState::Absent;
                        entry.trashed = Evidence::Known(true);
                    } else {
                        self.remotes.remove(&id);
                    }
                }
            }
        }
    }

    fn inside(&self, id: &RemoteId, folder: &RemoteId) -> bool {
        let mut current = id.clone();
        loop {
            if current == *folder {
                return true;
            }
            let parents = self.remotes.get(&current).map(|entry| &entry.parents);
            let Some(Evidence::Known(parents)) = parents else {
                return false;
            };
            current = parents[0].clone();
        }
    }

    /// Records that an item is synchronized, or that it was deleted on both sides.
    fn record(&mut self, context: &Context) {
        let (path, id) = (self.any_local(), self.any_remote());
        let deleted = self.random.one_in(4);
        let entry = path.as_ref().map(|path| self.locals[path].clone());
        let other = id.as_ref().map(|id| self.remotes[id].clone());
        let known = self.random.pick(&self.recorded).cloned();
        let (mut identity, revision) = match known {
            Some(known) if deleted || self.random.one_in(2) => known,
            _ if deleted => return,
            _ => {
                let Some(id) = id else { return };
                if self
                    .recorded
                    .iter()
                    .any(|(k, _)| k.remote_id.as_ref() == Some(&id))
                {
                    return;
                }
                let identity = FileIdentity {
                    account_id: context.config.account_id.clone(),
                    sync_root_id: context.config.sync_root_id.clone(),
                    item_id: Some(ItemId(format!("item-{}", id.0))),
                    remote_id: Some(id),
                    local_identity: Evidence::NotCollected,
                };
                (identity, 0)
            }
        };
        let own = identity
            .remote_id
            .as_ref()
            .and_then(|id| self.remotes.get(id));
        // Often only the cloud side of an item is confirmed again, where the file already was.
        let same = self
            .locals
            .values()
            .find(|entry| entry.identity == identity.local_identity)
            .filter(|_| self.random.one_in(2));
        let entry = same.cloned().or(entry);
        let (Some(mut entry), Some(mut other)) = (entry, own.cloned().or(other)) else {
            return;
        };
        other.remote_id.clone_from(&identity.remote_id);
        let taken = self
            .recorded
            .iter()
            .any(|(k, _)| k.item_id != identity.item_id && k.local_identity == entry.identity);
        // Unless the file took the place of another item, no two records name it.
        if taken && !self.random.one_in(4) {
            return;
        }
        identity.local_identity = entry.identity.clone();
        if deleted {
            entry.state = FileState::Absent;
            other.state = FileState::Absent;
            other.trashed = Evidence::Known(true);
        }
        let baseline = Baseline {
            state: BaselineState::Synced,
            local: Some(local_state(entry)),
            remote: Some(remote_state(other)),
            confirmed_at: Some(crate::models::DateTime {
                unix_millis: self.generation as i64,
            }),
            projection: Some(ProjectionKind::Native),
            adopted: false,
        };
        let revision = write(
            context,
            &identity,
            baseline,
            revision,
            self.random.one_in(5),
        );
        let item = identity.item_id.clone();
        self.recorded.retain(|(known, _)| known.item_id != item);
        self.recorded.push((identity, revision));
    }

    /// Records found in memory are those the Inventory finds by the same keys.
    fn assert_lookups(&self, context: &Context) {
        let records = context.snapshots().unwrap();
        let index = super::records::Records::new(&records);
        let lookup = |remote_id, local_identity, local_path| {
            let found = context.inventory.lookup(InventoryLookup {
                account_id: context.config.account_id.clone(),
                sync_root_id: context.config.sync_root_id.clone(),
                item_id: None,
                remote_id,
                local_identity,
                local_path,
            });
            (found.status, found.snapshot.map(|record| record.identity))
        };
        let locals = self.locals.values().map(|entry| {
            let stored = lookup(None, entry.identity.clone(), entry.path.clone());
            (index.local(entry, None, false, |_| false), stored)
        });
        let remotes = self.remotes.values().map(|entry| {
            let stored = lookup(entry.remote_id.clone(), Evidence::NotCollected, None);
            (index.remote(entry), stored)
        });
        for (found, stored) in locals.chain(remotes) {
            let record = found.record.map(|record| record.identity.clone());
            assert_eq!((found.status, record), stored);
        }
    }

    /// A reader of a few paths finds there what the whole view has there.
    fn assert_paths(&mut self, context: &Context, all: &[std::sync::Arc<File>]) {
        context.release_idle_view(std::time::Duration::ZERO);
        let paths: BTreeSet<_> = (0..3)
            .map(
                |_| match self.any_local().filter(|_| self.random.one_in(2)) {
                    Some(path) => path,
                    None => self.local_folder().join(self.name()),
                },
            )
            .collect();
        let at = |files: &[std::sync::Arc<File>]| {
            let mut found: Vec<_> = files
                .iter()
                .filter(|file| file.local.path.as_ref().is_some_and(|p| paths.contains(p)))
                .map(|file| {
                    format!(
                        "{:?} {:?} {:?} {:?} {:?}",
                        file.identity,
                        file.local,
                        file.remote,
                        file.inventory_lookup,
                        file.pending_operations
                    )
                })
                .collect();
            found.sort();
            found
        };
        let read = context.current_paths(&paths).unwrap().2;
        assert_eq!(at(&read), at(all));
    }

    /// Everything a failing round had, for its report.
    fn describe(&self, context: &Context, of_local: bool) -> String {
        let locals = self.locals.iter().map(|(path, entry)| {
            let folder = if is_folder(entry) { "/" } else { "" };
            format!("{}{folder}#{}", path.display(), inode_of(entry))
        });
        let remotes = self.remotes.iter().map(|(id, entry)| {
            let folder = if is_remote_folder(entry) { "/" } else { "" };
            format!("{}={:?}{folder} in {:?}", id.0, entry.name, entry.parents)
        });
        let records = context.snapshots().unwrap().into_iter().map(|record| {
            format!(
                "{:?} at {:?} is {:?}, synced {:?}, operations {:?}",
                record.identity.remote_id,
                record.local_path,
                record.identity.local_identity,
                record
                    .baseline
                    .local
                    .as_ref()
                    .map(|local| (local.state, &local.path)),
                record
                    .pending_operations
                    .iter()
                    .map(|o| o.state)
                    .collect::<Vec<_>>(),
            )
        });
        format!(
            "local round: {of_local}\n  {}\n  {}\n  {}",
            locals.collect::<Vec<_>>().join(", "),
            remotes.collect::<Vec<_>>().join(", "),
            records.collect::<Vec<_>>().join("\n  "),
        )
    }

    fn capture(&mut self, context: &Context, of_local: bool) -> ScopeCapture {
        self.generation += 1;
        let entries = if of_local {
            CaptureEntries::local(self.locals.values().cloned().collect())
        } else {
            let scope = ObservationScope {
                account_id: context.config.account_id.clone(),
                provider_id: context.config.provider_id.clone(),
                sync_root_id: context.config.sync_root_id.clone(),
            };
            let mut entries: Vec<_> = self.remotes.values().cloned().collect();
            for entry in &mut entries {
                entry.scope = scope.clone().into();
            }
            CaptureEntries::remote(entries)
        };
        round(
            context,
            self.generation,
            ObservationCoverage::Complete,
            entries,
        )
    }
}

fn checksum(content: usize) -> Evidence<crate::models::Checksum> {
    Evidence::Known(crate::models::Checksum {
        algorithm: "sha256".into(),
        value: ["abc", "def", "123"][content].into(),
    })
}
fn is_folder(entry: &LocalObservation) -> bool {
    entry.kind == Evidence::Known(crate::models::FileKind::Directory)
}
fn is_remote_folder(entry: &RemoteObservation) -> bool {
    entry.mime_type == Evidence::Known("application/vnd.google-apps.folder".into())
}
fn inode_of(entry: &LocalObservation) -> u64 {
    match &entry.identity {
        Evidence::Known(identity) => identity.inode,
        _ => 0,
    }
}

/// Takes an item through one operation; an unfinished one stays pending.
fn write(
    context: &Context,
    identity: &FileIdentity,
    baseline: Baseline,
    mut revision: u64,
    unfinished: bool,
) -> u64 {
    let item = identity.item_id.clone().unwrap();
    let operation = Id(format!("{}-{revision}", item.0));
    let pending = PendingOperation {
        id: operation.clone(),
        item_id: item.clone(),
        action: OperationAction::Upload,
        state: OperationState::Pending,
        remote_id: identity.remote_id.clone(),
        applied_effect: None,
        idempotency_key: None,
        recovery: None,
        recovery_diagnostic: None,
        created_at: crate::models::DateTime { unix_millis: 1 },
        updated_at: crate::models::DateTime { unix_millis: 1 },
    };
    let mut running = pending.clone();
    running.state = OperationState::Running;
    let effects = [
        PersistedEffect::Pending(pending),
        PersistedEffect::Pending(running),
        PersistedEffect::OperationApplied(AppliedEffect {
            local: baseline.local.clone(),
            remote: baseline.remote.clone(),
            remote_id: identity.remote_id.clone(),
            verified: true,
        }),
        PersistedEffect::BaselineConfirmed {
            baseline,
            parent: None,
        },
    ];
    for effect in effects.into_iter().take(if unfinished { 1 } else { 4 }) {
        let status = context
            .inventory
            .write(InventoryWrite {
                operation_id: operation.clone(),
                item_id: item.clone(),
                identity: identity.clone(),
                expected_revision: Some(revision),
                effect,
                recorded_at: crate::models::DateTime { unix_millis: 1 },
            })
            .status;
        if status != WriteStatus::Written {
            break;
        }
        revision += 1;
    }
    revision
}

/// Runs `steps` changes from one seed; returns the rounds that built a part and all rounds.
fn run(seed: u64, steps: usize) -> (usize, usize, usize) {
    let (mut context, directory) = context();
    if seed % 2 == 1 {
        context.config.provider_id = crate::models::ProviderId("dropbox".into());
    }
    context.set_on_demand(seed % 4 > 1);
    let mut world = World::new(seed);
    for _ in 0..12 {
        world.change_local();
        world.change_remote();
    }
    let mut owed = Owed::Everything;
    let mut assessed = BTreeSet::new();
    let (mut parts, mut rounds, mut trades) = (0, 0, 0);
    for step in 0..steps {
        if step > 1 {
            for _ in 0..world.random.next(3) {
                world.record(&context);
            }
        }
        let of_local = if step < 2 {
            step == 0
        } else {
            world.random.one_in(2)
        };
        for _ in 0..world.random.next(3) {
            if of_local {
                world.change_local();
            } else {
                world.change_remote();
            }
        }
        // A reader may bring the retained view further than the last round, or release it.
        match world.random.next(6) {
            0 => drop(context.current_files().unwrap()),
            1 => drop(context.release_idle_view(std::time::Duration::ZERO)),
            _ => {}
        }
        println!("step {step} {}", world.describe(&context, of_local));
        let capture = world.capture(&context, of_local);
        let round = context
            .build_capture_with(capture, &owed, activity::Trace::default())
            .unwrap();
        rounds += 1;
        let all = context.current_files().unwrap().2;
        if step > 1 && round.files.len() < all.len() {
            parts += 1;
        }
        trades += all
            .iter()
            .filter(|file| file.environment.name_trade.is_some())
            .count();
        world.assert_lookups(&context);
        world.assert_paths(&context, &all);
        // Whatever differs from the last round that was assessed is in this one.
        let (now, given) = (Context::comparable(&all), Context::comparable(&round.files));
        for file in &now {
            assert!(
                assessed.contains(file) || given.binary_search(file).is_ok(),
                "a changed File is left out: {file}"
            );
        }
        // The receiver can fall behind; the next rounds then hold what this one did.
        if world.random.one_in(4) {
            continue;
        }
        assessed = now.into_iter().collect();
        owed = round.view.map_or(Owed::Everything, |view| Owed::Items {
            view,
            items: Vec::new(),
        });
    }
    drop(context);
    let _ = std::fs::remove_dir_all(directory);
    (parts, rounds, trades)
}

#[test]
fn a_part_of_the_scope_gives_the_files_of_the_whole_scope() {
    let first = std::env::var("DRIVESYNC_REGION_SEED").ok();
    let (first, count) = first.map_or((0, 30), |seed| (seed.parse().unwrap(), 1));
    let count = std::env::var("DRIVESYNC_REGION_SEEDS").map_or(count, |n| n.parse().unwrap());
    let (mut parts, mut rounds, mut trades) = (0, 0, 0);
    for seed in first..first + count {
        println!("seed {seed}");
        let (built, all, traded) = run(seed, 40);
        parts += built;
        trades += traded;
        rounds += all;
    }
    assert!(
        parts * 4 > rounds,
        "only {parts} of {rounds} rounds built a part"
    );
    println!("{trades} trades");
    assert!(count < 30 || trades > 0, "no item waited for a name");
}
