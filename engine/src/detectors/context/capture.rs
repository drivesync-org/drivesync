//! Scoped current evidence and destination resolution. No synchronization writes occur here.
use super::{
    facts::{destinations, trading, Fact, Facts},
    records::Records,
    region::Seeds,
    *,
};
use crate::providers::NameRules;
use crate::SynchronizationProjectionIssue as ProjectionIssue;
use crate::{
    detectors::observation::models::{CaptureEntries, ScopeCapture},
    inventory::models::{InventoryScopeQuery, InventorySnapshot, InventoryVersion},
    models::{FileKind, ItemId, RemoteId},
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// See [`Context::remote_round_inputs`].
#[derive(Clone)]
pub(crate) struct RemoteRoundInputs {
    pub(crate) known_remote_ids: Vec<RemoteId>,
    pub(crate) content_required: Option<BTreeSet<RemoteId>>,
}

/// Most paths whose Files are kept for a reader that follows them.
const UNSETTLED_LIMIT: usize = 16_384;

#[derive(Default)]
pub(super) struct Captures {
    pub(super) local: Option<ScopeCapture>,
    pub(super) remote: Option<ScopeCapture>,
    /// The assembled view and the facts it was assembled from. Only those are kept: holding
    /// the enumerated records too would double the retained view.
    /// Files are shared with their readers, so a read of the view copies no File.
    pub(super) consolidated: Option<(Basis, Vec<Arc<File>>)>,
    /// What the last delivered round was assembled from, also while no view is retained.
    pub(super) delivered: Option<Arc<Facts>>,
    /// Number of the last round.
    pub(super) rounds: u64,
    /// The rounds that held a part of the scope since the last whole one, for as long as their
    /// receiver may not have assessed them.
    pub(super) recent: Vec<Recent>,
    /// Every File of the scope after the last round, to verify the rounds that built a part.
    #[cfg(test)]
    pub(super) whole: Vec<Arc<File>>,
    /// Remote round inputs and the facts they were derived from; see `remote_round_inputs`.
    pub(super) round_inputs: Option<(RoundInputsKey, RemoteRoundInputs)>,
    /// When a round or a reader last used `consolidated`; see [`Context::release_idle_view`].
    pub(super) used: Option<std::time::Instant>,
    /// Files of the paths that needed facts of the whole scope, and the Inventory version
    /// and capture horizon they describe; see [`Context::current_paths`].
    pub(super) unsettled: Option<Unsettled>,
}

#[cfg(test)]
pub(crate) static VERIFY_PARTS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

/// What a view was assembled from: its facts when both captures were complete, or only the
/// version of the Inventory.
#[derive(Clone)]
pub(super) enum Basis {
    Version(InventoryVersion),
    Facts(Arc<Facts>),
}
impl Basis {
    pub(super) fn version(&self) -> &InventoryVersion {
        match self {
            Self::Version(version) => version,
            Self::Facts(facts) => &facts.version,
        }
    }
}

/// What a round with a part of the scope held.
pub(super) struct Recent {
    /// The round before it.
    after: u64,
    view: u64,
    items: Vec<crate::SynchronizationItem>,
}

/// Most Files of unassessed rounds before a whole one is as good.
const RECENT_LIMIT: usize = 1024;

/// What the receiver of the rounds still has to see again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Owed {
    Everything,
    /// Every File of round `view` was assessed, and only these items need another look even if
    /// nothing about them changes.
    Items {
        view: u64,
        items: Vec<crate::SynchronizationItem>,
    },
}

/// The Files of one round for its receiver.
pub(crate) struct Round {
    pub(crate) files: Vec<Arc<File>>,
    /// Every item of the scope, also those whose File is left out because nothing changed.
    pub(crate) members: Arc<Members>,
    /// Names the round, so that a later one may hold only what changed since it.
    pub(crate) view: Option<u64>,
}

pub(super) struct Unsettled {
    version: InventoryVersion,
    horizon: u64,
    used: std::time::Instant,
    /// Every File at each path; empty when no item is there.
    files: BTreeMap<Path, Vec<Arc<File>>>,
}

#[derive(PartialEq)]
pub(super) struct RoundInputsKey {
    version: InventoryVersion,
    on_demand: bool,
    requested: BTreeSet<crate::models::ItemId>,
}
impl Context {
    #[cfg(test)]
    pub(crate) fn snapshots(&self) -> Result<Vec<InventorySnapshot>, ContextError> {
        self.snapshots_with(Trace::default())
    }

    /// Version of the Inventory as this Context reads it. Equal versions mean no record
    /// changed, so work derived from an enumeration at that version is still current.
    pub(super) fn inventory_version(&self) -> Result<InventoryVersion, ContextError> {
        self.inventory
            .version()
            .map_err(|_| ContextError::InventoryUnavailable)
    }

    #[cfg(test)]
    pub(super) fn snapshots_with(
        &self,
        trace: Trace<'_>,
    ) -> Result<Vec<InventorySnapshot>, ContextError> {
        let mut snapshots = Vec::new();
        self.visit_snapshots(trace, |snapshot| snapshots.push(snapshot))?;
        Ok(snapshots)
    }

    /// Every record as an assembly uses it: finished operations keep only what Files carry.
    fn records(&self, trace: Trace<'_>) -> Result<Vec<InventorySnapshot>, ContextError> {
        let mut records = Vec::new();
        self.visit_snapshots(trace, |mut record| {
            record.pending_operations = analysis_operations(record.pending_operations);
            records.push(record);
        })?;
        Ok(records)
    }

    /// Hands each scoped Inventory record to `visit` as it is read, so a caller that
    /// needs only some facts of each record never holds the whole scope at once.
    /// LibreOffice lock files and hidden folders that are not synchronized are left out; an invalid stored path fails the read.
    pub(super) fn visit_snapshots(
        &self,
        trace: Trace<'_>,
        mut visit: impl FnMut(InventorySnapshot),
    ) -> Result<(), ContextError> {
        let inventory_context = trace.inventory_context();
        let mut status = Ok(());
        #[cfg(test)]
        let mut count = 0;
        trace
            .wait(Resource::Inventory, || {
                self.inventory.visit_with_context(
                    InventoryScopeQuery {
                        account_id: self.config.account_id.clone(),
                        sync_root_id: self.config.sync_root_id.clone(),
                    },
                    inventory_context.as_ref(),
                    |snapshot| {
                        #[cfg(test)]
                        {
                            count += 1;
                        }
                        if status.is_err()
                            || snapshot
                                .local_path
                                .as_deref()
                                .is_some_and(crate::projections::libreoffice_lock_path)
                            || self.leaves_out(&snapshot)
                        {
                            return;
                        }
                        status = validate_stored_paths(&snapshot).map(|()| visit(snapshot));
                    },
                )
            })
            .map_err(|_| ContextError::InventoryUnavailable)?;
        #[cfg(test)]
        self.scope_work
            .record(crate::performance::profile::Work::InventoryEnumeration(
                count,
            ));
        status
    }

    pub(super) fn leaves_out(&self, record: &InventorySnapshot) -> bool {
        let hidden = self.config.hidden.as_ref();
        hidden.is_some_and(|hidden| hidden.leaves_out_record(record))
    }

    /// The last confirmed remote state of every item deleted on both replicas.
    pub(in crate::detectors) fn recorded_deletions(
        &self,
    ) -> Result<Vec<crate::inventory::models::RemoteState>, ContextError> {
        let mut deletions = Vec::new();
        self.visit_snapshots(Trace::default(), |snapshot| {
            if snapshot.baseline.state == crate::inventory::models::BaselineState::Synced {
                deletions.extend(snapshot.baseline.remote.filter(|remote| {
                    remote.state == FileState::Absent && remote.trashed == Evidence::Known(true)
                }));
            }
        })?;
        Ok(deletions)
    }

    /// Inputs of one remote observation round, read from a single scope enumeration:
    /// persisted remote IDs (probe candidates, not evidence of current presence) and,
    /// in on-demand mode, the items whose content must be observed.
    pub(in crate::detectors) fn remote_round_inputs(
        &self,
        activity: &ActivityGuard,
    ) -> Result<RemoteRoundInputs, ContextError> {
        let trace = Trace::new(activity);
        // The version is read before any enumeration, so inputs stored under it can only be
        // older than the records, never newer: a write in between changes the next version.
        let key = RoundInputsKey {
            version: self.inventory_version()?,
            on_demand: self.on_demand(),
            requested: self.materializations.lock().unwrap().clone(),
        };
        if let Some((held, inputs)) = &self
            .captures
            .lock()
            .map_err(|_| ContextError::InvalidCapture)?
            .round_inputs
        {
            if *held == key {
                return Ok(inputs.clone());
            }
        }
        let mut known_remote_ids = Vec::new();
        let mut content_required = key.on_demand.then(BTreeSet::new);
        // Read record by record: only remote IDs are kept, never the scope's histories.
        self.visit_snapshots(trace, |snapshot| {
            if let (Some(required), Some(id)) =
                (content_required.as_mut(), &snapshot.identity.remote_id)
            {
                if Self::content_required(&snapshot, &key.requested) {
                    required.insert(id.clone());
                }
            }
            known_remote_ids.extend(snapshot.identity.remote_id);
        })?;
        let inputs = RemoteRoundInputs {
            known_remote_ids,
            content_required,
        };
        self.captures
            .lock()
            .map_err(|_| ContextError::InvalidCapture)?
            .round_inputs = Some((key, inputs.clone()));
        Ok(inputs)
    }

    #[cfg(test)]
    pub(super) fn build_capture(&self, capture: ScopeCapture) -> Result<Vec<File>, ContextError> {
        self.build_capture_with(capture, &Owed::Everything, Trace::default())
            .map(|round| round.files.into_iter().map(Arc::unwrap_or_clone).collect())
    }

    /// An empty complete round is still evidence; partial rounds replace and invalidate old facts.
    pub(super) fn build_capture_with(
        &self,
        capture: ScopeCapture,
        owed: &Owed,
        trace: Trace<'_>,
    ) -> Result<Round, ContextError> {
        let _timing = crate::performance::Sample::begin("context_capture");
        crate::performance::event(
            "capture",
            (
                capture.generation,
                capture.collect_epoch,
                capture.coverage,
                match &capture.entries {
                    CaptureEntries::Local(entries) => ("local", entries.len()),
                    CaptureEntries::Remote(entries) => ("remote", entries.len()),
                },
            ),
        );
        let _round = trace
            .wait(Resource::Context, || self.rounds.lock())
            .map_err(|_| ContextError::InvalidCapture)?;
        if capture.account_id != self.config.account_id
            || capture.provider_id != self.config.provider_id
            || capture.sync_root_id != self.config.sync_root_id
            || capture.local_root != self.config.local_root.0
            || capture.remote_root_id != self.config.remote_root_id
        {
            return Err(ContextError::ScopeMismatch);
        }
        let mut keys = BTreeSet::new();
        let mut validating = trace.batch(
            Work::Validate,
            match &capture.entries {
                CaptureEntries::Local(entries) => entries.len(),
                CaptureEntries::Remote(entries) => entries.len(),
            },
        );
        match &capture.entries {
            CaptureEntries::Local(entries) => {
                for entry in entries.iter() {
                    self.validate_scope(&entry.sync_root_id)?;
                    validate_local_paths(entry)?;
                    let path = entry.path.as_ref().ok_or(ContextError::InvalidCapture)?;
                    if path.as_os_str().is_empty()
                        || path
                            .components()
                            .any(|c| !matches!(c, Component::Normal(_)))
                        || (capture.coverage == ObservationCoverage::Complete
                            && entry.coverage != ObservationCoverage::Complete)
                        || entry.state != FileState::Present
                        || !keys.insert(path.clone())
                    {
                        return Err(ContextError::InvalidCapture);
                    }
                    validating.advance();
                }
            }
            CaptureEntries::Remote(entries) => {
                for entry in entries.iter() {
                    self.validate_remote_scope(entry)?;
                    let id = entry
                        .remote_id
                        .as_ref()
                        .ok_or(ContextError::InvalidCapture)?;
                    if id.0.is_empty()
                        || id == &self.config.remote_root_id
                        || (capture.coverage == ObservationCoverage::Complete
                            && entry.state == FileState::Present
                            && (!matches!(&entry.parents, Evidence::Known(parents) if parents.len() == 1)
                                || entry.trashed != Evidence::Known(false)))
                        || !keys.insert(Path::from(&id.0))
                    {
                        return Err(ContextError::InvalidCapture);
                    }
                    validating.advance();
                }
            }
        }
        validating.finish();
        let version = self.inventory_version()?;
        let mut captures = trace
            .wait(Resource::Context, || self.captures.lock())
            .map_err(|_| ContextError::InvalidCapture)?;
        captures.used = Some(std::time::Instant::now());
        let previous = match &capture.entries {
            CaptureEntries::Local(_) => &mut captures.local,
            CaptureEntries::Remote(_) => &mut captures.remote,
        };
        if previous
            .as_ref()
            .is_some_and(|old| old.generation >= capture.generation)
        {
            return Err(ContextError::InvalidCapture);
        }
        let unchanged = previous
            .as_ref()
            .is_some_and(|previous| same_evidence(previous, &capture, trace));
        let epoch_changed = previous
            .as_ref()
            .is_none_or(|p| p.collect_epoch != capture.collect_epoch);
        let previous = previous.replace(capture);
        captures.rounds += 1;
        let complete = captures.complete();
        let followed = captures.delivered.as_ref().map(|facts| facts.version);
        if complete {
            if let Some(round) = self.changed_since(&mut captures, previous, &version, owed)? {
                if !unchanged || epoch_changed || followed != Some(version) {
                    self.horizon
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                return Ok(round);
            }
        }
        if unchanged && complete {
            if let Some((basis, mut files)) = captures.consolidated.take() {
                if *basis.version() == version {
                    if epoch_changed {
                        self.horizon
                            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    let _sample = crate::performance::Sample::begin("context_capture_reuse");
                    // Republished in place, so the retained view always carries the
                    // current captures' generations and readers can share it as is.
                    captures.republish(&mut files, trace);
                    captures.consolidated = Some((basis.clone(), files.clone()));
                    return Ok(captures.whole_round(basis, files));
                }
            }
        }
        self.horizon
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // Per-item cache entries from a previous generation must not survive capture invalidation.
        *trace
            .wait(Resource::Context, || self.cache.lock())
            .map_err(|_| ContextError::InvalidCapture)? = cache::Cache::default();
        // The retained view describes the previous evidence; never leave it behind a failure.
        captures.consolidated = None;
        captures.delivered = None;
        let (basis, files) = self.assemble_whole(&captures, version, trace)?;
        captures.consolidated = (captures.local.is_some() && captures.remote.is_some())
            .then(|| (basis.clone(), files.clone()));
        Ok(captures.whole_round(basis, files))
    }

    /// Reads every record and assembles the whole scope.
    fn assemble_whole(
        &self,
        captures: &Captures,
        version: InventoryVersion,
        trace: Trace<'_>,
    ) -> Result<(Basis, Vec<Arc<File>>), ContextError> {
        let records = self.records(trace)?;
        let files = self.assemble(captures, &records, None, trace)?;
        let facts = captures
            .settled(&records)
            .then(|| self.facts(captures, version, &records, &files));
        drop(records);
        let basis = facts.map_or(Basis::Version(version), |facts| Basis::Facts(facts.into()));
        Ok((basis, shared(files)))
    }

    fn facts(
        &self,
        captures: &Captures,
        version: InventoryVersion,
        records: &[InventorySnapshot],
        files: &[File],
    ) -> Facts {
        let observed = captures.locals(Trace::default());
        Facts {
            version,
            view: captures.rounds,
            requested: self.materializations.lock().unwrap().clone(),
            records: records.iter().map(Fact::new).collect(),
            destinations: destinations(files, |path| observed.contains_key(path)).collect(),
            trading: trading(files),
        }
    }

    /// The Files that the change from `previous` and the records written since the last round
    /// can reach, and those still owed. `None` when the scope must be assembled again.
    fn changed_since(
        &self,
        captures: &mut Captures,
        previous: Option<ScopeCapture>,
        version: &InventoryVersion,
        owed: &Owed,
    ) -> Result<Option<Round>, ContextError> {
        let (Some(previous), Some(delivered), Owed::Items { view, items }) =
            (previous, captures.delivered.clone(), owed)
        else {
            return Ok(None);
        };
        // Rounds the receiver did not finish yet may be superseded by this one, which then has
        // to hold what they held.
        captures.recent.retain(|round| round.view > *view);
        let unassessed = captures
            .recent
            .iter()
            .map(|round| round.items.len())
            .sum::<usize>();
        let oldest = captures
            .recent
            .first()
            .map_or(delivered.view, |round| round.after);
        if oldest != *view || unassessed > RECENT_LIMIT || self.needs_whole_scope() {
            return Ok(None);
        }
        let _sample = crate::performance::Sample::begin("context_capture_part");
        let seeds = || {
            let mut seeds = Seeds::default();
            let capture = match &previous.entries {
                CaptureEntries::Local(_) => captures.local.as_ref(),
                CaptureEntries::Remote(_) => captures.remote.as_ref(),
            };
            capture
                .is_some_and(|capture| seeds.captures(&previous, capture))
                .then_some(seeds)
        };
        let Some(mut delivering) = seeds() else {
            return Ok(None);
        };
        let unassessed = captures.recent.iter().flat_map(|round| &round.items);
        for item in items.iter().chain(unassessed) {
            delivering.follow(item);
        }
        let Some((facts, region)) = self.advance(captures, &delivered, version, delivering)? else {
            return Ok(None);
        };
        // The retained view may have followed the Inventory further than the last round.
        let held = captures.consolidated.take();
        if let Some((Basis::Facts(basis), mut files)) = held {
            let current = if basis.version == delivered.version {
                region.update(&mut files);
                Some(facts.clone())
            } else {
                let seeds = seeds().unwrap_or_default();
                self.advance(captures, &basis, version, seeds)?
                    .map(|(facts, region)| {
                        region.update(&mut files);
                        facts
                    })
            };
            if let Some(basis) = current {
                captures.republish(&mut files, Trace::default());
                captures.consolidated = Some((Basis::Facts(basis), files));
            }
        }
        let (Some(local), Some(remote)) = (&captures.local, &captures.remote) else {
            return Ok(None);
        };
        let round = Round {
            members: facts.members(local, remote).into(),
            view: Some(facts.view),
            files: region.files.clone(),
        };
        #[cfg(test)]
        self.verify_part(captures, &region, &round, *version)?;
        captures.recent.push(Recent {
            after: delivered.view,
            view: facts.view,
            items: round
                .files
                .iter()
                .map(|file| crate::SynchronizationItem {
                    item_id: file.identity.item_id.clone(),
                    remote_id: file.identity.remote_id.clone(),
                    local_path: file.local.path.clone(),
                    display_name: None,
                })
                .collect(),
        });
        captures.delivered = Some(facts);
        crate::performance::event("context_part", round.files.len());
        Ok(Some(round))
    }

    /// Follows `basis` to the present: the facts now, and the Files that changed since.
    fn advance(
        &self,
        captures: &Captures,
        basis: &Facts,
        version: &InventoryVersion,
        mut seeds: Seeds,
    ) -> Result<Option<(Arc<Facts>, super::region::Region)>, ContextError> {
        let requested = self.materializations.lock().unwrap().clone();
        for item in basis.requested.symmetric_difference(&requested) {
            seeds.item(item);
        }
        seeds.items.extend(&basis.trading);
        let Some(mut current) = self.current_records(basis, &mut seeds)? else {
            return Ok(None);
        };
        let Some(region) = self.assemble_region(captures, seeds, &mut current)? else {
            return Ok(None);
        };
        let mut facts = Facts {
            version: *version,
            view: captures.rounds,
            requested,
            records: current.facts,
            destinations: basis.destinations.clone(),
            trading: basis.trading.clone(),
        };
        let observed: std::collections::HashSet<_> =
            match captures.local.as_ref().map(|c| &c.entries) {
                Some(CaptureEntries::Local(entries)) if !region.files.is_empty() => entries
                    .iter()
                    .filter_map(|entry| entry.path.as_ref())
                    .collect(),
                _ => Default::default(),
            };
        region.settle(&mut facts, |path| observed.contains(path));
        Ok(Some((facts.into(), region)))
    }

    /// The evidence of `files`, without when and how it was read.
    #[cfg(test)]
    pub(super) fn comparable(files: &[Arc<File>]) -> Vec<String> {
        let mut files: Vec<_> = files
            .iter()
            .map(|file| {
                let mut file = File::clone(file);
                file.registration_id = file
                    .registration_id
                    .map(|_| crate::models::ItemId(String::new()));
                // How an entry was read last is no evidence, so an unchanged one keeps it.
                file.observations.latest_origin = crate::models::ObservationOrigin::Scanner;
                file.observations.observed_at.unix_millis = 0;
                file.observations.local_epoch = None;
                file.observations.remote_epoch = None;
                file.observations.local_generation = None;
                file.observations.remote_generation = None;
                format!("{file:?}")
            })
            .collect();
        files.sort();
        files
    }

    /// Compares a round that built a part of the scope with the assembly of all of it, unless
    /// a benchmark measures what the part alone costs.
    #[cfg(test)]
    fn verify_part(
        &self,
        captures: &mut Captures,
        region: &super::region::Region,
        round: &Round,
        version: InventoryVersion,
    ) -> Result<(), ContextError> {
        if !VERIFY_PARTS.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(());
        }
        let mut updated = captures.whole.clone();
        region.update(&mut updated);
        let records = self.records(Trace::default())?;
        let whole = shared(self.assemble(captures, &records, None, Trace::default())?);
        // Records written meanwhile belong to the next round.
        if self.inventory_version()? != version {
            captures.whole = updated;
            return Ok(());
        }
        {
            let (part, all) = (Self::comparable(&updated), Self::comparable(&whole));
            if part != all {
                let only = |a: &[String], b: &[String]| {
                    a.iter()
                        .filter(|file| !b.contains(file))
                        .cloned()
                        .collect::<Vec<_>>()
                };
                let (missing, extra) = (only(&all, &part), only(&part, &all));
                panic!(
                    "a part differs from the whole scope\nwhole:\n{}\npart:\n{}",
                    missing.join("\n"),
                    extra.join("\n")
                );
            }
            let members = Members::of(&whole, captures.local.as_ref());
            assert_eq!(*round.members, members);
        }
        captures.whole = whole;
        Ok(())
    }

    /// Drops the assembled view and the Files kept for followed paths, and the per-item
    /// cache the view was built with, once no round
    /// and no reader has used them for `idle`. Both are derived from the retained captures
    /// and the Inventory, so the next round or reader assembles them again as after any
    /// capture change; at rest the service then holds no File per item. Returns whether
    /// anything was released.
    pub(crate) fn release_idle_view(&self, idle: std::time::Duration) -> bool {
        let Ok(_round) = self.rounds.lock() else {
            return false;
        };
        let Ok(mut captures) = self.captures.lock() else {
            return false;
        };
        let dropped = captures
            .unsettled
            .take_if(|held| held.used.elapsed() >= idle)
            .is_some();
        if captures.consolidated.is_none()
            || captures.used.is_some_and(|used| used.elapsed() < idle)
        {
            return dropped;
        }
        captures.consolidated = None;
        drop(captures);
        if let Ok(mut cache) = self.cache.lock() {
            *cache = cache::Cache::default();
        }
        true
    }

    /// Whether the Context holds a complete local capture of `epoch` with the same evidence
    /// as `observations`. A detector uses it to skip delivering a read that carries nothing new,
    /// without retaining a copy of its own.
    pub(crate) fn holds_local_capture(
        &self,
        epoch: u64,
        observations: &[Arc<crate::detectors::observation::models::LocalObservation>],
    ) -> bool {
        let Ok(captures) = self.captures.lock() else {
            return false;
        };
        captures.local.as_ref().is_some_and(|held| {
            held.coverage == ObservationCoverage::Complete
                && held.collect_epoch == epoch
                && matches!(&held.entries, CaptureEntries::Local(entries)
                    if entries.len() == observations.len()
                        && entries.iter().zip(observations).all(|(a, b)| a.same_evidence(b)))
        })
    }

    /// Generation and size of the complete remote capture the Context holds for `epoch`.
    pub(crate) fn remote_capture_generation(&self, epoch: u64) -> Option<(u64, usize)> {
        let captures = self.captures.lock().ok()?;
        let held = captures.remote.as_ref().filter(|held| {
            held.coverage == ObservationCoverage::Complete && held.collect_epoch == epoch
        })?;
        match &held.entries {
            CaptureEntries::Remote(entries) => Some((held.generation, entries.len())),
            CaptureEntries::Local(_) => None,
        }
    }

    /// Whether the Context holds a complete remote capture of `epoch` with the same evidence
    /// as `observations`; the remote counterpart of [`Self::holds_local_capture`].
    pub(crate) fn holds_remote_capture(
        &self,
        epoch: u64,
        observations: &[Arc<crate::detectors::observation::RemoteObservation>],
    ) -> bool {
        let Ok(captures) = self.captures.lock() else {
            return false;
        };
        captures.remote.as_ref().is_some_and(|held| {
            held.coverage == ObservationCoverage::Complete
                && held.collect_epoch == epoch
                && matches!(&held.entries, CaptureEntries::Remote(entries)
                    if entries.len() == observations.len()
                        && entries.iter().zip(observations).all(|(a, b)| a.same_evidence(b)))
        })
    }

    /// Read-only projection input. No collection, audit, dispatch or baseline write occurs.
    /// The view retained by the last round is reused while the Inventory still matches it;
    /// only changed inputs cause a new assembly, which is then retained for later readers.
    pub(crate) fn current_files(&self) -> Result<(u64, bool, Vec<Arc<File>>), ContextError> {
        let _round = self
            .rounds
            .lock()
            .map_err(|_| ContextError::InvalidCapture)?;
        let before = self.inventory_version()?;
        let mut captures = self
            .captures
            .lock()
            .map_err(|_| ContextError::InvalidCapture)?;
        captures.used = Some(std::time::Instant::now());
        let files = match &captures.consolidated {
            // Every round republishes the retained view in place: shared, not copied.
            Some((basis, files)) if *basis.version() == before => files.clone(),
            _ => self.follow_view(&mut captures, before)?,
        };
        let stable = before == self.inventory_version()?;
        Ok((
            self.horizon.load(std::sync::atomic::Ordering::SeqCst),
            stable,
            files,
        ))
    }

    /// Brings the retained view to the present Inventory, or assembles one when there is none.
    fn follow_view(
        &self,
        captures: &mut Captures,
        version: InventoryVersion,
    ) -> Result<Vec<Arc<File>>, ContextError> {
        if let Some((Basis::Facts(basis), mut files)) = captures.consolidated.take() {
            if captures.complete() && !self.needs_whole_scope() {
                let followed = self.advance(captures, &basis, &version, Seeds::default())?;
                if let Some((facts, region)) = followed {
                    region.update(&mut files);
                    captures.consolidated = Some((Basis::Facts(facts), files.clone()));
                    return Ok(files);
                }
            }
        }
        let (basis, files) = self.assemble_whole(captures, version, Trace::default())?;
        if captures.local.is_some() && captures.remote.is_some() {
            captures.consolidated = Some((basis, files.clone()));
        }
        Ok(files)
    }

    /// Current evidence for one item, selected by logical identity or current local path.
    ///
    /// Capture-derived facts come from the view retained by the last round, which is
    /// assembled only when no round has retained one yet. Persisted facts (baseline,
    /// pending operations, conflict, revision) are read again for this item alone, so
    /// waiting on one demand costs one indexed Inventory lookup rather than a scope
    /// enumeration and assembly. The result is consistent as read: Inventory writes are
    /// per item and atomic. `None` means the item is not part of the current view.
    pub(crate) fn current_item(
        &self,
        selector: &ItemSelector,
    ) -> Result<Option<File>, ContextError> {
        let _round = self
            .rounds
            .lock()
            .map_err(|_| ContextError::InvalidCapture)?;
        let mut captures = self
            .captures
            .lock()
            .map_err(|_| ContextError::InvalidCapture)?;
        captures.used = Some(std::time::Instant::now());
        let selected = |file: &&File| match selector {
            ItemSelector::Item(id) => file.identity.item_id.as_ref() == Some(id),
            ItemSelector::Path(path) => file.local.path.as_ref() == Some(path),
            ItemSelector::Remote(id) => file.identity.remote_id.as_ref() == Some(id),
        };
        let mut file = match &captures.consolidated {
            Some((_, files)) => files.iter().map(Arc::as_ref).find(selected).cloned(),
            None => {
                let version = self.inventory_version()?;
                let files = self.follow_view(&mut captures, version)?;
                files.iter().map(Arc::as_ref).find(selected).cloned()
            }
        };
        drop(captures);
        let Some(current) = file.as_mut() else {
            return Ok(None);
        };
        let Some(item_id) = current.identity.item_id.clone() else {
            return Ok(file);
        };
        let lookup = self
            .inventory
            .lookup(crate::inventory::models::InventoryLookup {
                account_id: self.config.account_id.clone(),
                sync_root_id: self.config.sync_root_id.clone(),
                item_id: Some(item_id.clone()),
                remote_id: None,
                local_identity: Evidence::NotCollected,
                local_path: None,
            });
        match (lookup.status, lookup.snapshot) {
            (InventoryLookupStatus::Found, Some(snapshot)) => {
                current.baseline = snapshot.baseline;
                current.pending_operations = analysis_operations(snapshot.pending_operations);
                current.prior_conflict = snapshot.prior_conflict;
                current.inventory_revision = Some(snapshot.revision);
                current.environment.materialize = self.materialization_requested(current);
                Ok(file)
            }
            (InventoryLookupStatus::NotFound, _) => Ok(None),
            _ => Err(ContextError::InventoryUnavailable),
        }
    }

    /// Current evidence for the items at `paths` only, for a reader that follows a few
    /// files of the scope. Returns the capture horizon, whether the Inventory stayed the
    /// same during the read, and the Files.
    ///
    /// The retained view is read when it is current, without postponing its release.
    /// Otherwise a synchronized item is read directly from the captures and its Inventory
    /// record. For any other item only the Files around these paths are built. They are kept
    /// until the evidence changes, together with those of the paths asked about before.
    pub(crate) fn current_paths(
        &self,
        paths: &BTreeSet<Path>,
    ) -> Result<(u64, bool, Vec<Arc<File>>), ContextError> {
        let _round = self
            .rounds
            .lock()
            .map_err(|_| ContextError::InvalidCapture)?;
        let before = self.inventory_version()?;
        let horizon = self.horizon.load(std::sync::atomic::Ordering::SeqCst);
        let mut captures = self
            .captures
            .lock()
            .map_err(|_| ContextError::InvalidCapture)?;
        let requested = |file: &&Arc<File>| {
            file.local
                .path
                .as_ref()
                .is_some_and(|path| paths.contains(path))
        };
        let files = match &captures.consolidated {
            Some((basis, files)) if *basis.version() == before => {
                files.iter().filter(requested).cloned().collect()
            }
            _ => {
                let mut files = self.settled(&captures, paths);
                let settled: BTreeSet<_> = files
                    .iter()
                    .filter_map(|file| file.local.path.clone())
                    .collect();
                let rest: Vec<_> = paths.difference(&settled).cloned().collect();
                let held = captures
                    .unsettled
                    .take()
                    .filter(|held| held.version == before && held.horizon == horizon);
                if rest.is_empty() {
                    captures.unsettled = held;
                } else {
                    let mut unsettled = held.unwrap_or_else(|| Unsettled {
                        version: before,
                        horizon,
                        used: std::time::Instant::now(),
                        files: BTreeMap::new(),
                    });
                    let new: BTreeSet<Path> = rest
                        .iter()
                        .filter(|path| !unsettled.files.contains_key(*path))
                        .cloned()
                        .collect();
                    if !new.is_empty() {
                        if unsettled.files.len() + new.len() > UNSETTLED_LIMIT {
                            unsettled.files.retain(|path, _| paths.contains(path));
                        }
                        let built = self.files_at(&captures, &new, before)?;
                        let mut at: BTreeMap<Path, Vec<Arc<File>>> =
                            new.iter().map(|path| (path.clone(), Vec::new())).collect();
                        for file in built {
                            let path = file.local.path.as_ref();
                            if let Some(found) = path.and_then(|path| at.get_mut(path)) {
                                found.push(file.clone());
                            }
                        }
                        unsettled.files.append(&mut at);
                    }
                    unsettled.used = std::time::Instant::now();
                    let found = rest.iter().filter_map(|path| unsettled.files.get(path));
                    files.extend(found.flatten().cloned());
                    captures.unsettled = Some(unsettled);
                }
                files
            }
        };
        let stable = before == self.inventory_version()?;
        Ok((horizon, stable, files))
    }

    /// Every File at `paths`, and possibly others. The facts of the last round lead to them;
    /// without any, the records of the whole scope do.
    fn files_at(
        &self,
        captures: &Captures,
        paths: &BTreeSet<Path>,
        version: InventoryVersion,
    ) -> Result<Vec<Arc<File>>, ContextError> {
        if let Some(facts) = captures.delivered.as_ref().filter(|_| captures.complete()) {
            let mut seeds = Seeds::default();
            seeds.paths.clone_from(paths);
            if !self.needs_whole_scope() {
                if let Some((_, region)) = self.advance(captures, facts, &version, seeds)? {
                    return Ok(region.files);
                }
            }
        }
        let records = self.records(Trace::default())?;
        self.assemble(captures, &records, Some(paths), Trace::default())
            .map(shared)
    }

    /// Files at `paths` whose bound local and remote entries both still match the confirmed
    /// baseline. No other item can change what those entries say about them, so nothing
    /// else of the scope is read. Facts about destinations and names are left uncollected.
    fn settled(&self, captures: &Captures, paths: &BTreeSet<Path>) -> Vec<Arc<File>> {
        let (Some(local), Some(remote)) = (&captures.local, &captures.remote) else {
            return Vec::new();
        };
        let (CaptureEntries::Local(locals), CaptureEntries::Remote(remotes)) =
            (&local.entries, &remote.entries)
        else {
            return Vec::new();
        };
        if local.coverage != ObservationCoverage::Complete
            || remote.coverage != ObservationCoverage::Complete
        {
            return Vec::new();
        }
        let mut bound = BTreeMap::new();
        for entry in locals.iter() {
            let Some(path) = entry.path.as_ref().filter(|path| paths.contains(*path)) else {
                continue;
            };
            let Evidence::Known(_) = &entry.identity else {
                continue;
            };
            let lookup =
                self.inventory
                    .lookup_unrecorded(crate::inventory::models::InventoryLookup {
                        account_id: self.config.account_id.clone(),
                        sync_root_id: self.config.sync_root_id.clone(),
                        item_id: None,
                        remote_id: None,
                        local_identity: entry.identity.clone(),
                        local_path: Some(path.clone()),
                    });
            let (InventoryLookupStatus::Found, Some(snapshot)) = (lookup.status, lookup.snapshot)
            else {
                continue;
            };
            if snapshot.identity.local_identity != entry.identity
                || snapshot.local_path != entry.path
                || validate_stored_paths(&snapshot).is_err()
            {
                continue;
            }
            if let Some(id) = snapshot.identity.remote_id.clone() {
                bound.insert(id, (entry, snapshot));
            }
        }
        let mut files = Vec::with_capacity(bound.len());
        for entry in remotes.iter() {
            let Some((local_entry, snapshot)) =
                entry.remote_id.as_ref().and_then(|id| bound.remove(id))
            else {
                continue;
            };
            let file = File {
                identity: snapshot.identity,
                registration_id: None,
                local: local_state(LocalObservation::clone(local_entry)),
                remote: remote_state(RemoteObservation::clone(entry)),
                baseline: snapshot.baseline,
                pending_operations: analysis_operations(snapshot.pending_operations),
                prior_conflict: snapshot.prior_conflict,
                inventory_revision: Some(snapshot.revision),
                inventory_lookup: InventoryLookupStatus::Found,
                environment: self.config.environment(),
                initial_association_authorized: self.config.initial_association_authorized,
                association_candidates: Vec::new(),
                observations: Observations {
                    local_epoch: Some(local.collect_epoch),
                    remote_epoch: Some(remote.collect_epoch),
                    remote_generation: Some(remote.generation),
                    latest_origin: ObservationOrigin::Remote,
                    local_coverage: local.coverage,
                    remote_coverage: remote.coverage,
                    local_generation: Some(local.generation),
                    observed_at: local.observed_at,
                },
            };
            if crate::sync_view::confirmed(&file) {
                files.push(Arc::new(file));
            }
        }
        files
    }

    /// Builds the Files of the scope, or with `paths` every File found at one of them, equal
    /// to those of the whole scope. Files at other paths may then be included or missing.
    pub(super) fn assemble(
        &self,
        captures: &Captures,
        snapshots: &[InventorySnapshot],
        paths: Option<&BTreeSet<Path>>,
        trace: Trace<'_>,
    ) -> Result<Vec<File>, ContextError> {
        let (total, observations) = captures.observations();
        let view = View::new(
            captures,
            snapshots,
            &self.config.remote_root_id,
            NameRules::for_provider(&self.config.provider_id),
            self.on_demand(),
            Pairing {
                former: self.config.former.is_some(),
                present: self.pairs_present_files(),
            },
            trace,
        );
        if view.paired_all && captures.complete() && self.on_demand() {
            self.present_files_paired();
        }
        let related = paths.map(|paths| Related::new(paths, &view));
        let records = Records::new(snapshots);
        let mut batch = trace.batch(Work::Build, total);
        // Observations are copied out of the captures one at a time, and a File that repeats
        // an item already built is dropped at once, so neither a second copy of the captures
        // nor the duplicates are ever held together with the assembled view.
        let mut files = Vec::new();
        let mut identities = BTreeSet::new();
        for observation in observations {
            batch.advance();
            if related
                .as_ref()
                .is_some_and(|related| !related.observation(&observation))
            {
                continue;
            }
            let found = match &observation {
                Captured::Local(_, entry) => records.local(
                    entry,
                    view.holder(&entry.identity),
                    view.reused(&entry.identity),
                    |there| view.left(there, entry.path.as_ref()),
                ),
                Captured::Remote(entry) => records.remote(entry),
            };
            if found
                .record
                .and_then(|record| record.identity.item_id.as_ref())
                .is_some_and(|id| identities.contains(id))
            {
                continue;
            }
            // The item it belongs to reports a file that was saved by replacement and moved.
            if matches!(&observation, Captured::Local(_, entry) if view.resettled_at(entry)) {
                continue;
            }
            let record = found.record.cloned();
            let mut file = self.compose(observation.to_owned(), found.status, record)?;
            if found.record.is_some() {
                file.environment.local_root_available =
                    matches!(file.local.state, FileState::Present | FileState::Absent);
                file.environment.remote_available = matches!(
                    file.remote.state,
                    FileState::Present | FileState::Absent | FileState::OutsideScope
                );
            }
            self.enrich_view(&mut file, &view);
            file.environment.misplaced = found
                .record
                .is_some_and(|record| view.misplaced(&file, record));
            if let Some(id) = &file.identity.item_id {
                identities.insert(id.clone());
            }
            files.push(file);
        }
        batch.finish();
        // Reopened Inventory records are revisited even when neither capture lists them.
        let mut revisiting = trace.batch(Work::InventoryRecords, snapshots.len());
        for snapshot in snapshots {
            revisiting.advance();
            if related
                .as_ref()
                .is_some_and(|related| !related.record(snapshot))
                || snapshot
                    .identity
                    .item_id
                    .as_ref()
                    .is_some_and(|id| identities.contains(id))
            {
                continue;
            }
            let mut file = File {
                identity: snapshot.identity.clone(),
                registration_id: None,
                local: {
                    let mut local = unknown_local_state();
                    local.path = snapshot.local_path.clone();
                    local
                },
                remote: unknown_remote_state(),
                baseline: snapshot.baseline.clone(),
                pending_operations: snapshot.pending_operations.clone(),
                prior_conflict: snapshot.prior_conflict.clone(),
                inventory_revision: Some(snapshot.revision),
                inventory_lookup: InventoryLookupStatus::Found,
                environment: self.config.environment(),
                initial_association_authorized: self.config.initial_association_authorized,
                association_candidates: Vec::new(),
                observations: Observations {
                    local_epoch: None,
                    remote_epoch: None,
                    remote_generation: None,
                    latest_origin: ObservationOrigin::Remote,
                    local_coverage: ObservationCoverage::Unavailable,
                    remote_coverage: ObservationCoverage::Unavailable,
                    local_generation: None,
                    observed_at: crate::detectors::observation::scanner::now(),
                },
            };
            self.enrich_view(&mut file, &view);
            files.push(file);
        }
        revisiting.finish();
        // A file that its item already stands at, as after a move or a revalidated remount, is not
        // a second item because its former keys no longer agree. Analyzed alone while the item is
        // busy, it would be taken for a conflict.
        let represented: BTreeMap<_, _> = files
            .iter()
            .filter(|file| {
                file.identity.item_id.is_some()
                    && file.inventory_lookup == InventoryLookupStatus::Found
                    && file.local.state == FileState::Present
                    && matches!(file.local.identity, Evidence::Known(_))
            })
            .filter_map(|file| Some((file.local.path.clone()?, file.local.identity.clone())))
            .collect();
        // Until both captures complete, as after a start, a remount or an upload that the service
        // does not list yet, the persisted records remain the deferred candidates: a place that
        // disagrees with them is not yet a conflict.
        let settled = view.local_complete && view.remote_complete;
        files.retain(|file| {
            file.identity.item_id.is_some()
                || file.identity.remote_id.is_some()
                || file.inventory_lookup != InventoryLookupStatus::Ambiguous
                || settled
                    && !file
                        .local
                        .path
                        .as_ref()
                        .and_then(|path| represented.get(path))
                        .is_some_and(|identity| identity == &file.local.identity)
        });
        // The remote item adopts its former descriptor. The descriptor's own local-only
        // lookup is the same pair, not a second item.
        files.retain(|file| {
            file.identity.item_id.is_some()
                || file.identity.remote_id.is_some()
                || !matches!(file.association_candidates.as_slice(), [candidate] if candidate.former)
        });
        sort(&mut files);
        #[cfg(test)]
        self.scope_work
            .record(crate::performance::profile::Work::ContextAssembly(
                files.len(),
            ));
        Ok(files)
    }

    pub(super) fn enrich(&self, file: &mut File, trace: Trace<'_>) -> Result<(), ContextError> {
        let captures = trace
            .wait(Resource::Context, || self.captures.lock())
            .map_err(|_| ContextError::InvalidCapture)?;
        if captures.local.is_none() && captures.remote.is_none() {
            return Ok(());
        }
        let snapshots = self.records(trace)?;
        let view = View::new(
            &captures,
            &snapshots,
            &self.config.remote_root_id,
            NameRules::for_provider(&self.config.provider_id),
            self.on_demand(),
            Pairing {
                former: self.config.former.is_some(),
                present: self.pairs_present_files(),
            },
            trace,
        );
        self.enrich_view(file, &view);
        Ok(())
    }

    /// The only derived fact that depends on the requested-materialization set.
    pub(super) fn materialization_requested(&self, file: &File) -> bool {
        file.identity
            .item_id
            .as_ref()
            .is_some_and(|id| self.materializations.lock().unwrap().contains(id))
            || file
                .pending_operations
                .iter()
                .rev()
                .find(|op| op.action == crate::models::OperationAction::Materialize)
                .is_some_and(|op| {
                    op.state != crate::inventory::models::OperationState::Confirmed
                        && !op.recovery_diagnostic.as_ref().is_some_and(|proof| {
                            proof.issue == Some(crate::inventory::models::RecoveryIssue::Cancelled)
                        })
                })
    }

    fn enrich_view(&self, file: &mut File, view: &View<'_>) {
        file.environment.on_demand = self.on_demand();
        file.environment.materialize = self.materialization_requested(file);
        let captures = view.captures;
        let local = &view.local;
        let remote = &view.remote;
        let local_complete = view.local_complete;
        let remote_complete = view.remote_complete;
        if let Some(capture) = &captures.local {
            file.observations.observed_at = capture.observed_at;
            file.observations.local_generation = Some(capture.generation);
            file.observations.local_epoch = Some(capture.collect_epoch);
            file.observations.local_coverage = capture.coverage;
            file.environment.local_root_available =
                capture.coverage != ObservationCoverage::Unavailable;
        }
        if let Some(capture) = &captures.remote {
            file.observations.remote_coverage = capture.coverage;
            file.observations.remote_generation = Some(capture.generation);
            file.observations.remote_epoch = Some(capture.collect_epoch);
            file.environment.remote_available =
                capture.coverage != ObservationCoverage::Unavailable;
        }
        file.environment.local_replacement = Evidence::NotCollected;
        if file.identity.item_id.is_some() {
            let displaced = view.displaced(&file.identity);
            file.environment.displaced_by = displaced.cloned().map(Arc::new);
            let displaced = displaced.is_some();
            if let Some(capture) = &captures.remote {
                file.remote = file
                    .identity
                    .remote_id
                    .as_ref()
                    .and_then(|id| remote.get(id))
                    .map(|entry| remote_state((*entry).clone()))
                    .unwrap_or_else(unknown_remote_state);
                if capture.coverage == ObservationCoverage::Unavailable {
                    file.remote = unknown_remote_state();
                    file.remote.state = FileState::Unavailable;
                }
                if let Some(digest) = crate::evidence::deleted_content(&file.remote, &file.baseline)
                {
                    file.remote.checksum = digest;
                }
            }
            if let Some(capture) = &captures.local {
                let registered = file.baseline.local.as_ref().and_then(|s| s.path.as_ref());
                let path = file.local.path.as_ref().or(registered).cloned();
                let resettled = file
                    .identity
                    .item_id
                    .as_ref()
                    .and_then(|item| view.resettled.get(item));
                // An incarnation may move only once in a complete scope, with no other owner.
                let moved = if local_complete && remote_complete {
                    view.locate(&file.identity).filter(|entry| {
                        entry.path != path
                            && path
                                .as_ref()
                                .is_none_or(|p| view.passed_on(p, &file.identity))
                            && entry
                                .path
                                .as_ref()
                                .is_some_and(|p| view.vacant(p, &file.identity))
                    })
                } else {
                    None
                };
                file.local = unknown_local_state();
                if let Some(entry) = moved {
                    file.local = local_state(entry.clone());
                } else if let Some(entry) = resettled {
                    file.local = local_state((*entry).clone());
                    file.environment.local_replacement = Evidence::Known(true);
                } else if let Some(path) = path {
                    if let Some(entry) = local.get(&path) {
                        // A reused path is not sufficient to attach a replacement inode to this item.
                        if matches!((&entry.identity, &file.identity.local_identity), (Evidence::Known(a), Evidence::Known(b)) if a == b)
                        {
                            file.local = local_state((*entry).clone());
                        } else if local_complete && remote_complete
                            && file.baseline.local.as_ref().is_some_and(|old| old.state == FileState::Absent)
                            && file.baseline.remote.as_ref().is_some_and(|old|
                                old.state == FileState::Absent && old.trashed == Evidence::Known(true)
                                    && crate::conflicts::remote_matches(old, &file.remote))
                            && crate::evidence::another_incarnation(&entry.identity, &file.identity.local_identity)
                            && !local.values().any(|e| e.identity == file.identity.local_identity)
                        {
                            // The historical incarnation is still absent even
                            // though another incarnation now occupies its path.
                            file.local = file.baseline.local.clone().unwrap();
                        } else if local_complete && remote_complete
                            && !self.config.verified_portal_root
                            && file.baseline.state == crate::inventory::models::BaselineState::Synced
                            && file.baseline.local.as_ref().is_some_and(|old| old.state == FileState::Present
                                && old.kind == Evidence::Known(FileKind::Directory)
                                && old.identity == file.identity.local_identity)
                            && file.remote.state == FileState::Absent
                            && file.remote.trashed == Evidence::Known(true)
                            && matches!((&entry.identity, &file.identity.local_identity),
                                (Evidence::Known(a), Evidence::Known(b)) if a.birth_ns.is_some() && b.birth_ns.is_some() && a != b)
                            && (displaced || !view.present(&file.identity))
                        {
                            // The folder is gone from both sides; what now has its name is
                            // another item, which this one must not hold back.
                            file.local = file.baseline.local.clone().unwrap();
                            file.local.state = FileState::Absent;
                        } else if self.config.verified_portal_root
                            && local_complete && remote_complete
                            && file.baseline.state == crate::inventory::models::BaselineState::Synced
                            && file.baseline.local.as_ref().zip(file.baseline.remote.as_ref())
                                .is_some_and(|(old_local, old_remote)| {
                                    let current = local_state((*entry).clone());
                                    crate::evidence::portal_directory_slot(&current, old_local, &file.remote, old_remote)
                                        || crate::evidence::portal_reference_slot(&current, &file.remote, &file.baseline, &file.identity)
                                        || crate::evidence::portal_placeholder_slot(&current, &file.remote, &file.baseline, &file.identity)
                                })
                            && view.owned_once(&path)
                            && !file.pending_operations.iter().any(|operation| matches!(operation.state,
                                crate::inventory::models::OperationState::Pending | crate::inventory::models::OperationState::Running | crate::inventory::models::OperationState::AppliedUnconfirmed))
                            && !local.values().any(|current| current.identity == file.identity.local_identity)
                            && matches!(&entry.identity, Evidence::Known(_))
                            && local.values().filter(|current| current.identity == entry.identity).count() == 1
                        {
                            file.local = local_state((*entry).clone());
                            file.environment.local_replacement = Evidence::Known(true);
                        } else if local_complete
                            && remote_complete
                            && file.baseline.state
                                == crate::inventory::models::BaselineState::Synced
                            && entry.kind == Evidence::Known(FileKind::Regular)
                            && file.baseline.local.as_ref().is_some_and(|old| {
                                old.kind == entry.kind && old.path.as_ref() == Some(&path)
                                    && old.representation == Evidence::Known(crate::placeholder::LocalRepresentation::Content)
                                    && entry.representation == old.representation
                            })
                            && file.baseline.remote.as_ref().is_some_and(|old| {
                                old.id == file.identity.remote_id
                                    && (crate::evidence::unmodified_binary(&file.remote, old)
                                        // Deleted there meanwhile: the edit is still of this item.
                                        || file.remote.trashed == Evidence::Known(true)
                                        || (file.remote.state==FileState::Present
                                            && file.baseline.local.as_ref().is_some_and(|old_local|
                                                matches!((&old_local.checksum,&entry.checksum,&old.checksum,&file.remote.checksum),
                                                    (Evidence::Known(a),Evidence::Known(b),Evidence::Known(c),Evidence::Known(d)) if a!=b && c!=d))))
                            })
                            && (displaced
                                || !view.present(&file.identity))
                            && view.vacant(&path, &file.identity)
                            && local
                                .values()
                                .filter(|e| e.identity == entry.identity)
                                .count()
                                == 1
                        {
                            // The persisted synchronized slot binds this edit; inode reuse alone never does.
                            file.local = local_state((*entry).clone());
                            file.environment.local_replacement = Evidence::Known(true);
                        } else if view.takes_place(&file.identity, &path, entry) {
                            // Saved again by replacement before it was sent. Nothing of the
                            // first file reached the service, so the item is what is there now.
                            file.local = local_state((*entry).clone());
                            file.environment.local_replacement = Evidence::Known(true);
                        }
                    } else if local_complete && (displaced || !view.present(&file.identity)) {
                        if let Some(old) = &file.baseline.local {
                            file.local = old.clone();
                        }
                        file.local.state = FileState::Absent;
                        file.local.path = Some(path);
                    }
                }
                if capture.coverage == ObservationCoverage::Unavailable {
                    file.local.state = FileState::Unavailable;
                }
            }
        }
        let associated = |id: &RemoteId| view.associated.get(id).cloned();
        // Destination evidence is rebuilt from this pair of rounds, never carried across failure.
        file.environment.destination_local_parent = Evidence::NotCollected;
        file.environment.destination_remote_parent_id = Evidence::NotCollected;
        file.environment.remote_parent_recreated = false;
        file.environment.remote_move_cycle = Evidence::NotCollected;
        file.environment.name_trade = None;
        file.environment.destination_remote_matches = Evidence::NotCollected;
        file.environment.destination_remote_names = Evidence::NotCollected;
        file.environment.destination_remote_associations = Evidence::NotCollected;
        file.environment.destination_local_names = Evidence::NotCollected;
        file.environment.destination_local_occupied = Evidence::NotCollected;
        if let (Evidence::Known(parents), Evidence::Known(name)) =
            (&file.remote.parents, &file.remote.name)
        {
            if parents.len() == 1 && valid_name(name) {
                if file.remote.state == FileState::Absent
                    && file.remote.trashed == Evidence::Known(true)
                {
                    // An explicit trash probe establishes this item's parent independently of
                    // unrelated inaccessible IDs. It never establishes a free destination.
                    if let Some(parent) = associated(&parents[0]).filter(|_| {
                        captures
                            .remote
                            .as_ref()
                            .is_some_and(|c| c.coverage == ObservationCoverage::Complete)
                    }) {
                        file.environment.destination_local_parent = Evidence::Known(parent);
                    }
                }
                let projected_name = match &file.remote.mime_type {
                    Evidence::Known(_) => file
                        .remote
                        .id
                        .as_ref()
                        .and_then(|id| view.names.get(id))
                        .cloned(),
                    _ => None,
                };
                let Some(projected_name) = projected_name else {
                    file.environment.projection_issue = Some(ProjectionIssue::InvalidRemoteName);
                    return;
                };
                let collisions = view
                    .matches
                    .get(&(parents[0].clone(), name.clone()))
                    .cloned()
                    .unwrap_or_default();
                if remote_complete {
                    file.environment.destination_remote_matches =
                        Evidence::Known(collisions.clone());
                    if let Some((names, associations)) = view.siblings.get(&parents[0]) {
                        file.environment.destination_remote_names = Evidence::Known(names.clone());
                        file.environment.destination_remote_associations =
                            Evidence::Known(associations.clone());
                    }
                    if let Some(parent) = associated(&parents[0]) {
                        file.environment.destination_local_parent = Evidence::Known(parent.clone());
                        if local_complete {
                            file.environment.destination_local_names = Evidence::Known(
                                view.local_names.get(&parent).cloned().unwrap_or_default(),
                            );
                        }
                    }
                }
                if let Some(parent) = associated(&parents[0]).filter(|_| {
                    remote_complete
                        && collisions.len() == 1
                        && view
                            .projected_matches
                            .get(&(parents[0].clone(), projected_name.clone()))
                            .is_some_and(|ids| ids.len() == 1)
                }) {
                    let destination = parent.join(&projected_name);
                    file.environment.destination_local_parent = Evidence::Known(parent);
                    if local_complete {
                        file.environment.destination_local_occupied =
                            Evidence::Known(local.contains_key(&destination));
                        if !local.contains_key(&destination)
                            && (file.identity.item_id.is_none()
                                || (file.baseline.state
                                    == crate::inventory::models::BaselineState::NeverSynced
                                    && (!matches!(file.identity.local_identity, Evidence::Known(_))
                                        // The file that was sent became a document of the
                                        // service and is gone, so its reference takes over.
                                        || (file.local.state == FileState::Absent
                                            && crate::projections::workspace(&file.remote))))
                                // So does an ordinary file that became a document later.
                                || (file.local.state == FileState::Absent
                                    && crate::evidence::became_document(
                                        &file.remote,
                                        &file.baseline,
                                    )))
                        {
                            file.local.state = FileState::Absent;
                            // What the slot held before says nothing about the reference.
                            file.local.representation = Evidence::NotCollected;
                            file.local.path = Some(destination.clone());
                            file.local.name = Evidence::Known(projected_name.clone());
                            file.local.parent =
                                Evidence::Known(destination.parent().unwrap().to_path_buf());
                            file.environment.destination_remote_parent_id =
                                Evidence::Known(parents[0].clone());
                        }
                    }
                }
            } else if parents.len() == 1 && remote_complete {
                // An unstorable name is repaired on the provider; sibling names on both
                // replicas let the Analyzer choose a free repaired name.
                if let Some((names, _)) = view.siblings.get(&parents[0]) {
                    file.environment.destination_remote_names = Evidence::Known(names.clone());
                }
                if let Some(parent) = associated(&parents[0]).filter(|_| local_complete) {
                    file.environment.destination_local_names =
                        Evidence::Known(view.local_names.get(&parent).cloned().unwrap_or_default());
                }
            }
        }
        if let (Evidence::Known(parent), Evidence::Known(name)) =
            (&file.local.parent, &file.local.name)
        {
            let destination = if parent.as_os_str().is_empty() {
                Some(self.config.remote_root_id.clone())
            } else {
                let ids = view.local_parents.get(parent).cloned().unwrap_or_default();
                if ids.len() == 1 {
                    ids.into_iter().next()
                } else {
                    None
                }
            };
            if let Some(parent_id) = destination {
                file.environment.destination_remote_parent_id = Evidence::Known(parent_id.clone());
                if remote_complete {
                    // A derived local filename is not the provider's document name.
                    let placeholder_name = matches!(
                        file.local.representation,
                        Evidence::Known(crate::placeholder::LocalRepresentation::Placeholder(_))
                    ) || (file.environment.on_demand
                        && file.local.state == FileState::Absent
                        && matches!(&file.remote.mime_type, Evidence::Known(mime) if crate::providers::kind(mime) == crate::providers::RemoteKind::Binary));
                    let destination_name = match &file.remote.mime_type {
                        _ if placeholder_name => name.strip_suffix(".dsync").map(str::to_owned),
                        Evidence::Known(mime) if crate::projections::workspace(&file.remote) => {
                            crate::providers::native::logical_name(name, mime)
                        }
                        _ => None,
                    }
                    .unwrap_or_else(|| name.clone());
                    file.environment.name_trade =
                        view.name_trade(file, &(parent_id.clone(), destination_name.clone()));
                    let matches = view
                        .matches
                        .get(&(parent_id.clone(), destination_name))
                        .cloned()
                        .unwrap_or_default();
                    if matches.is_empty()
                        && file.identity.remote_id.is_none()
                        && file.baseline.state
                            == crate::inventory::models::BaselineState::NeverSynced
                    {
                        file.remote.state = FileState::Absent;
                        file.remote.name = Evidence::Known(name.clone());
                        file.remote.parents = Evidence::Known(vec![parent_id.clone()]);
                        file.environment.destination_local_parent = Evidence::Known(parent.clone());
                    }
                    file.environment.destination_remote_matches = Evidence::Known(matches);
                }
            }
        }
        if file.local.kind == Evidence::Known(FileKind::Directory) {
            if let (Some(id), Evidence::Known(parent)) = (
                &file.identity.remote_id,
                &file.environment.destination_remote_parent_id,
            ) {
                file.environment.remote_move_cycle =
                    view.move_cycle(id, parent, &self.config.remote_root_id);
            }
        }
        // A source tree can disappear with all of its parents. Retain a verified
        // historical parent only for a synchronized, completely observed local absence.
        // Internal parent moves and active/ambiguous associations remain ineligible.
        if file.local.state == FileState::Absent
            && local_complete
            && remote_complete
            && file.baseline.state == crate::inventory::models::BaselineState::Synced
            && file.environment.destination_local_parent == Evidence::NotCollected
        {
            if let (Evidence::Known(parent), Evidence::Known(parents)) =
                (&file.local.parent, &file.remote.parents)
            {
                if parents.len() == 1
                    && !parent.as_os_str().is_empty()
                    && !view.local.contains_key(parent)
                {
                    let matches: Vec<_> = view
                        .snapshots
                        .iter()
                        .filter(|snapshot| {
                            snapshot.identity.remote_id.as_ref() == Some(&parents[0])
                                && snapshot.local_path.as_ref() == Some(parent)
                        })
                        .collect();
                    if let [snapshot] = matches.as_slice() {
                        if snapshot.baseline.state == crate::inventory::models::BaselineState::Synced
                            && snapshot.baseline.local.as_ref().is_some_and(|local| local.state == FileState::Present
                                && local.kind == Evidence::Known(FileKind::Directory)
                                && local.identity == snapshot.identity.local_identity)
                            && matches!(snapshot.identity.local_identity, Evidence::Known(_))
                            && !view.local.values().any(|entry| entry.identity == snapshot.identity.local_identity)
                            && !snapshot.pending_operations.iter().any(|op| matches!(op.state,
                                crate::inventory::models::OperationState::Pending | crate::inventory::models::OperationState::Running | crate::inventory::models::OperationState::AppliedUnconfirmed))
                            && view.remote.get(&parents[0]).is_some_and(|remote| remote.state == FileState::Present && remote.trashed == Evidence::Known(false)) {
                            file.environment.destination_local_parent = Evidence::Known(parent.clone());
                            file.environment.destination_remote_parent_id = Evidence::Known(parents[0].clone());
                        }
                    }
                }
            }
        }
        // Provider trash can hide an entire parent chain. Its previously confirmed
        // association remains valid for a present local replica, never a new destination.
        if file.remote.state == FileState::Absent
            && file.remote.trashed == Evidence::Known(true)
            && file.local.state == FileState::Present
            && local_complete
            && remote_complete
            && file.environment.destination_local_parent == Evidence::NotCollected
        {
            if let (Evidence::Known(parent), Evidence::Known(parents)) =
                (&file.local.parent, &file.remote.parents)
            {
                if parents.len() == 1 && !parent.as_os_str().is_empty() {
                    let candidates: Vec<_> = view
                        .snapshots
                        .iter()
                        .filter(|s| {
                            s.identity.remote_id.as_ref() == Some(&parents[0])
                                && s.local_path.as_ref() == Some(parent)
                        })
                        .collect();
                    if let [snapshot] = candidates.as_slice() {
                        if snapshot.baseline.state == crate::inventory::models::BaselineState::Synced
                            && snapshot.baseline.local.as_ref().is_some_and(|local| local.state == FileState::Present && local.kind == Evidence::Known(FileKind::Directory) && local.identity == snapshot.identity.local_identity)
                            && matches!(snapshot.identity.local_identity, Evidence::Known(_))
                            && view.local.get(parent).is_some_and(|local| local.identity == snapshot.identity.local_identity)
                            && !snapshot.pending_operations.iter().any(|op| matches!(op.state, crate::inventory::models::OperationState::Pending | crate::inventory::models::OperationState::Running | crate::inventory::models::OperationState::AppliedUnconfirmed))
                            && view.remote.get(&parents[0]).is_some_and(|remote| remote.state == FileState::Absent && remote.trashed == Evidence::Known(true))
                        {
                            file.environment.destination_local_parent = Evidence::Known(parent.clone());
                            file.environment.destination_remote_parent_id = Evidence::Known(parents[0].clone());
                        }
                    }
                }
            }
        }
        // A provider that cannot restore folders gave the folder of this deleted item another
        // identity. No record holds the old one, and the local folder answers for the new one.
        if file.remote.state == FileState::Absent
            && file.remote.trashed == Evidence::Known(true)
            && file.local.state == FileState::Present
            && local_complete
            && remote_complete
            && file.environment.destination_local_parent == Evidence::NotCollected
            && !crate::providers::restores_folders(&self.config.provider_id)
        {
            if let (Evidence::Known(parent), Evidence::Known(parents), Evidence::Known(current)) = (
                &file.local.parent,
                &file.remote.parents,
                &file.environment.destination_remote_parent_id,
            ) {
                if parents.len() == 1
                    && !parent.as_os_str().is_empty()
                    && !view.registered.contains(&parents[0])
                    && view.associated.get(current) == Some(parent)
                    && file
                        .baseline
                        .remote
                        .as_ref()
                        .is_some_and(|b| b.parents == file.remote.parents)
                    && file
                        .baseline
                        .local
                        .as_ref()
                        .is_some_and(|b| b.parent == file.local.parent)
                {
                    file.environment.destination_local_parent = Evidence::Known(parent.clone());
                    file.environment.remote_parent_recreated = true;
                }
            }
        }
        file.environment.trash_tree_safe = if file.local.kind
            != Evidence::Known(FileKind::Directory)
        {
            Evidence::NotApplicable
        } else if local_complete && remote_complete {
            let path = file.local.path.as_ref();
            let id = file.identity.remote_id.as_ref();
            Evidence::Known(!view.local.keys().any(|p| path.is_some_and(|root| p != root && p.starts_with(root)))
                && !view.remote.iter().any(|(child_id, r)| matches!(&r.parents, Evidence::Known(parents) if id.is_some_and(|id| parents.contains(id)))
                    && !view.snapshots.iter().any(|s| s.identity.remote_id.as_ref() == Some(child_id) && view.retired_tombstone(s)))
                && !view.snapshots.iter().any(|s| s.identity.item_id != file.identity.item_id && !view.retired_tombstone(s) && (
                    s.local_path.as_ref().is_some_and(|p| path.is_some_and(|root| p != root && p.starts_with(root)))
                    || s.baseline.remote.as_ref().is_some_and(|r| matches!(&r.parents, Evidence::Known(parents) if id.is_some_and(|id| parents.contains(id)))))))
        } else {
            Evidence::NotCollected
        };
        self.projection_policy(file, view);
        // Project names through the captured tree only to gather candidates. Duplicate projections
        // remain multiple candidates, without merging sides or granting adoption permission.
        file.association_candidates.clear();
        let projected = file
            .remote
            .id
            .as_ref()
            .and_then(|id| view.projected.get(id));
        let paths: BTreeSet<_> = file.local.path.iter().chain(projected).collect();
        for path in paths {
            if let (Some(local_entry), Some(entries)) = (local.get(path), view.candidates.get(path))
            {
                file.association_candidates
                    .extend(entries.iter().map(|entry| {
                        let local = local_state((*local_entry).clone());
                        let remote = remote_state((*entry).clone());
                        AssociationCandidate {
                            former: self.former_descriptor(&local, &remote, view),
                            local,
                            remote,
                            parents_correspond: match (&local_entry.parent, &entry.parents) {
                                (
                                    Evidence::Known(local_parent),
                                    Evidence::Known(remote_parents),
                                ) if remote_parents.len() == 1
                                    && view.associated.get(&remote_parents[0])
                                        == Some(local_parent) =>
                                {
                                    Evidence::Known(true)
                                }
                                _ => Evidence::NotCollected,
                            },
                        }
                    }));
            }
        }
        if file.inventory_lookup == InventoryLookupStatus::NotFound {
            if let [candidate] = file.association_candidates.as_slice() {
                if let Some(descriptor) =
                    crate::placeholder::descriptor(&candidate.local).filter(|_| candidate.former)
                {
                    // The bytes stay as they are, so the item keeps the ID they carry.
                    file.registration_id = Some(descriptor.identity().item_id.clone());
                    if file.environment.projection_issue
                        == Some(ProjectionIssue::OccupiedWorkspacePath)
                    {
                        file.environment.projection_issue = None;
                    }
                }
            }
        }
    }
    /// Whether `local` is the intact descriptor of `remote` written by a proven former
    /// connection, while no Inventory record holds that item.
    fn former_descriptor(
        &self,
        local: &crate::inventory::models::LocalState,
        remote: &crate::inventory::models::RemoteState,
        view: &View<'_>,
    ) -> bool {
        self.config.former.as_ref().is_some_and(|former| {
            crate::placeholder::descriptor(local).is_some_and(|descriptor| {
                former.wrote(descriptor)
                    && remote.id.as_ref() == Some(&descriptor.identity().remote_id)
                    && !view.registered.contains(&descriptor.identity().remote_id)
                    && crate::evidence::equivalent(local, remote)
            })
        })
    }
    fn projection_policy(&self, file: &mut File, view: &View<'_>) {
        use crate::projections;
        use crate::providers::{kind, RemoteKind};
        file.environment.projection_issue = None;
        // What is gone from both sides keeps no name from another item.
        let gone = file.local.state == FileState::Absent
            && file.remote.state == FileState::Absent
            && file.remote.trashed == Evidence::Known(true);
        let materialization_collision = !gone
            && file.baseline.projection
                == Some(crate::inventory::models::ProjectionKind::RemoteOnlyShortcut)
            && file
                .local
                .path
                .as_ref()
                .and_then(|path| crate::placeholder::content_path(path).ok())
                .is_some_and(|target| view.local.contains_key(&target));
        let occupied_initial_content = file.environment.on_demand
            && file.baseline.state == crate::inventory::models::BaselineState::NeverSynced
            && matches!(&file.remote.mime_type, Evidence::Known(mime) if kind(mime) == RemoteKind::Binary)
            && file
                .remote
                .id
                .as_ref()
                .and_then(|id| view.projected.get(id))
                .and_then(|path| crate::placeholder::content_path(path).ok())
                .is_some_and(|path| view.local.contains_key(&path));
        let reason = if materialization_collision || occupied_initial_content {
            Some(ProjectionIssue::NameCollision)
        } else if file.local.state == FileState::Present
            && !matches!(
                file.local.kind,
                Evidence::Known(FileKind::Regular | FileKind::Directory)
            )
        {
            Some(ProjectionIssue::SpecialLocalFile)
        } else if file.local.state == FileState::Present
            && !matches!(&file.local.name,Evidence::Known(n) if projections::valid_name(n))
        {
            Some(ProjectionIssue::InvalidLocalName)
        } else if let Some(issue) = view.name_rule_issue(file) {
            Some(issue)
        } else if let (Evidence::Known(name), Evidence::Known(mime)) =
            (&file.remote.name, &file.remote.mime_type)
        {
            let projected = file
                .remote
                .id
                .as_ref()
                .and_then(|id| view.names.get(id))
                .cloned();
            if projected.is_none() {
                Some(ProjectionIssue::InvalidRemoteName)
            } else if kind(mime) == RemoteKind::RemoteShortcut {
                Some(ProjectionIssue::DriveShortcut)
            } else if kind(mime) == RemoteKind::Unsupported {
                Some(ProjectionIssue::UnsupportedDriveType)
            } else if let Evidence::Known(parents) = &file.remote.parents {
                if parents.len() == 1
                    && (view
                        .matches
                        .get(&(parents[0].clone(), name.clone()))
                        .is_some_and(|ids| ids.len() > 1)
                        || projected.as_ref().is_some_and(|projected| {
                            view.projected_matches
                                .get(&(parents[0].clone(), projected.clone()))
                                .is_some_and(|ids| ids.len() > 1)
                        }))
                {
                    Some(ProjectionIssue::NameCollision)
                } else if kind(mime) == RemoteKind::NativeDocument
                    && file.baseline.state != crate::inventory::models::BaselineState::Synced
                    && (file.local.state == FileState::Present
                        || file.environment.destination_local_occupied == Evidence::Known(true))
                {
                    Some(ProjectionIssue::OccupiedWorkspacePath)
                } else if kind(mime) == RemoteKind::Binary
                    && !file.environment.on_demand
                    && file.baseline.projection
                        != Some(crate::inventory::models::ProjectionKind::RemoteOnlyShortcut)
                    && file.remote.state == FileState::Present
                    && (!matches!(&file.remote.checksum,Evidence::Known(h) if crate::providers::valid_checksum(h))
                        || !matches!(file.remote.size, Evidence::Known(_)))
                {
                    Some(ProjectionIssue::MissingRemoteContentEvidence)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        file.environment.projection_issue = reason;
        if file.environment.projection_issue.is_none()
            && file.identity.remote_id.is_none()
            && file.local.state == FileState::Present
        {
            if let (Evidence::Known(parent), Evidence::Known(name)) = (
                &file.environment.destination_remote_parent_id,
                &file.local.name,
            ) {
                if view.projected_matches.get(&(parent.clone(),name.clone())).is_some_and(|ids|ids.iter().any(|id|view.remote.get(id).is_some_and(|r|matches!(&r.mime_type,Evidence::Known(m) if kind(m)==RemoteKind::NativeDocument))))
                    || view.matches.get(&(parent.clone(),name.clone())).is_some_and(|ids|ids.iter().any(|id|view.remote.get(id).is_some_and(|r|matches!(&r.mime_type,Evidence::Known(m) if kind(m)==RemoteKind::NativeDocument)))) {
                    // One Workspace document and an unassociated local slot do not
                    // establish duplicate remote names. Preserve the local file for review.
                    file.environment.projection_issue=Some(ProjectionIssue::OccupiedWorkspacePath);
                }
            }
        }
    }
}
/// What can place a File at some requested paths. An item is found there by its record's
/// path, by its baseline, by the incarnation it moved with, or as a remote item whose
/// projected name is the last component of the path. Every observation of such an item is
/// related too, so that the item is built from the same one as in the whole scope.
struct Related<'a> {
    paths: BTreeSet<&'a Path>,
    identities: BTreeSet<IdentityKey>,
    remotes: BTreeSet<&'a RemoteId>,
    records: BTreeSet<&'a crate::models::ItemId>,
}
impl<'a> Related<'a> {
    fn new(requested: &'a BTreeSet<Path>, view: &'a View<'_>) -> Self {
        let names: BTreeSet<_> = requested
            .iter()
            .filter_map(|path| path.file_name()?.to_str())
            .collect();
        let mut related = Self {
            paths: requested.iter().collect(),
            identities: requested
                .iter()
                .filter_map(|path| identity_key(&view.local.get(path)?.identity))
                .collect(),
            remotes: view
                .names
                .iter()
                .filter(|(_, name)| names.contains(name.as_str()))
                .map(|(id, _)| id)
                .collect(),
            records: BTreeSet::new(),
        };
        let found: Vec<_> = view
            .snapshots
            .iter()
            .filter(|snapshot| {
                let baseline = snapshot.baseline.local.as_ref();
                let identity = &snapshot.identity;
                [
                    snapshot.local_path.as_ref(),
                    baseline.and_then(|local| local.path.as_ref()),
                ]
                .into_iter()
                .flatten()
                .any(|path| related.paths.contains(path))
                    || identity_key(&identity.local_identity)
                        .is_some_and(|key| related.identities.contains(&key))
                    || identity
                        .remote_id
                        .as_ref()
                        .is_some_and(|id| related.remotes.contains(id))
            })
            .collect();
        for (item, entry) in &view.resettled {
            if entry
                .path
                .as_ref()
                .is_some_and(|path| requested.contains(path))
            {
                related.records.insert(item);
            }
        }
        for snapshot in found {
            related.paths.extend(&snapshot.local_path);
            related
                .identities
                .extend(identity_key(&snapshot.identity.local_identity));
            related.remotes.extend(&snapshot.identity.remote_id);
            related.records.extend(&snapshot.identity.item_id);
        }
        related
    }

    fn observation(&self, observation: &Captured<'_>) -> bool {
        match observation {
            Captured::Local(_, entry) => {
                entry
                    .path
                    .as_ref()
                    .is_some_and(|path| self.paths.contains(path))
                    || identity_key(&entry.identity)
                        .is_some_and(|key| self.identities.contains(&key))
            }
            Captured::Remote(entry) => entry
                .remote_id
                .as_ref()
                .is_some_and(|id| self.remotes.contains(id)),
        }
    }

    fn record(&self, snapshot: &InventorySnapshot) -> bool {
        snapshot
            .identity
            .item_id
            .as_ref()
            .is_some_and(|id| self.records.contains(id))
    }
}
pub(super) type IdentityKey = (u64, u64, Option<u64>);
pub(super) fn identity_key(
    identity: &Evidence<crate::models::LocalIdentity>,
) -> Option<IdentityKey> {
    match identity {
        Evidence::Known(id) => Some((id.device_id, id.inode, id.mount_id)),
        _ => None,
    }
}
/// Raw names and Inventory-associated ids of one remote directory's children, shared by every
/// child so that a directory of N items does not cost N times N.
type Siblings = (Arc<[String]>, Arc<[RemoteId]>);

/// Derived once per round. These indexes accelerate reads without introducing identity claims.
/// Which files, already in the local folder, stand for remote items that are not recorded yet.
#[derive(Clone, Copy)]
struct Pairing {
    /// Those that a proven former connection left with the same content.
    former: bool,
    /// Any file in the place of the item.
    present: bool,
}
struct View<'a> {
    /// Whether no item waits to be paired with a file that was already here.
    paired_all: bool,
    names: BTreeMap<RemoteId, String>,
    snapshots: &'a [InventorySnapshot],
    captures: &'a Captures,
    root: &'a RemoteId,
    local: BTreeMap<Path, &'a LocalObservation>,
    remote: BTreeMap<RemoteId, &'a RemoteObservation>,
    siblings: BTreeMap<RemoteId, Siblings>,
    local_names: BTreeMap<Path, Arc<[String]>>,
    associated: BTreeMap<RemoteId, Path>,
    /// Remote items that already have an Inventory record.
    registered: BTreeSet<&'a RemoteId>,
    local_parents: BTreeMap<Path, Vec<RemoteId>>,
    matches: BTreeMap<(RemoteId, String), Vec<RemoteId>>,
    projected: BTreeMap<RemoteId, Path>,
    candidates: BTreeMap<Path, Vec<&'a RemoteObservation>>,
    projected_matches: BTreeMap<(RemoteId, String), Vec<RemoteId>>,
    incarnations: BTreeMap<IdentityKey, Vec<&'a LocalObservation>>,
    /// Positions of the records at each path.
    owners: BTreeMap<Path, Vec<usize>>,
    /// Files saved by replacement and moved before the item was seen in place, by item.
    resettled: BTreeMap<&'a ItemId, &'a LocalObservation>,
    /// Records under each incarnation, by position. A file that replaced another item is held by
    /// both records until the one it left is settled.
    persisted_identities: BTreeMap<(IdentityKey, Option<u128>), Vec<usize>>,
    /// Inodes without a birth time that a later file got, so that no record names their entry.
    recycled: BTreeSet<IdentityKey>,
    /// Items whose inode a later file got, also when that file is already an item.
    former: BTreeSet<ItemId>,
    local_complete: bool,
    remote_complete: bool,
    rules: NameRules,
    /// Names each folder holds under one folded name. Empty while the provider compares
    /// names like Linux does.
    folded_local: BTreeMap<(Path, String), usize>,
    folded_remote: BTreeMap<(RemoteId, String), Vec<&'a str>>,
}
impl<'a> View<'a> {
    /// Why the provider's folders cannot hold the local name of `file`, if they cannot.
    /// A name the provider already holds for this item is always representable.
    fn name_rule_issue(&self, file: &File) -> Option<ProjectionIssue> {
        let (FileState::Present, Evidence::Known(name)) = (file.local.state, &file.local.name)
        else {
            return None;
        };
        // An item only planned for the provider also carries a name, the one it would get.
        let held = file.remote.state == FileState::Present
            && file.remote.name == Evidence::Known(name.clone());
        if self.rules.case_sensitive() || held {
            return None;
        }
        if !self.rules.accepts(name) {
            return Some(ProjectionIssue::InvalidLocalName);
        }
        let folded = self.rules.folded(name);
        if file.identity.remote_id.is_some() {
            // Only a local rename the provider cannot repeat; a remote one still applies here.
            let renamed_here = file.baseline.remote.as_ref().is_some_and(|baseline| {
                baseline.name == file.remote.name
                    && matches!(&baseline.name, Evidence::Known(current)
                        if self.rules.folded(current) == folded
                            && !self.rules.renames(current, name))
            });
            return renamed_here.then_some(ProjectionIssue::InvalidLocalName);
        }
        let local = matches!(&file.local.parent, Evidence::Known(parent)
            if self.folded_local.get(&(parent.clone(), folded.clone())).is_some_and(|count| *count > 1));
        let remote = matches!(&file.environment.destination_remote_parent_id, Evidence::Known(parent)
        if self.folded_remote.get(&(parent.clone(), folded)).is_some_and(|names| {
            names.iter().any(|other| other != name)
        }));
        (local || remote).then_some(ProjectionIssue::NameCollision)
    }
    /// A proposed edge is cyclic iff its destination reaches its source. Captures
    /// supply single-parent identities; an incomplete or cyclic chain stays unknown.
    /// Uses the same acyclicity invariant/reference as [`projected_paths`]; this
    /// read-only fact leaves the synchronization decision to Analyzer.
    /// O(depth log depth) time and O(depth) space, with no wall-clock assumptions.
    fn move_cycle(&self, source: &RemoteId, target: &RemoteId, root: &RemoteId) -> Evidence<bool> {
        if !self.remote_complete {
            return Evidence::NotCollected;
        }
        let mut next = target;
        let mut seen = BTreeSet::new();
        loop {
            if next == source {
                return Evidence::Known(true);
            }
            if next == root {
                return Evidence::Known(false);
            }
            if !seen.insert(next) {
                return Evidence::Unavailable;
            }
            let Some(entry) = self.remote.get(next) else {
                return Evidence::NotCollected;
            };
            if entry.state != FileState::Present || entry.trashed != Evidence::Known(false) {
                return Evidence::NotCollected;
            }
            let Evidence::Known(parents) = &entry.parents else {
                return Evidence::NotCollected;
            };
            if parents.len() != 1 {
                return Evidence::NotCollected;
            }
            next = &parents[0];
        }
    }

    /// History is not an active descendant only when both complete captures still prove
    /// its confirmed trash baseline. Unknown effects, conflicts, restored identities and
    /// reused paths remain blockers. Mere absence or tombstone age is never sufficient.
    fn retired_tombstone(&self, snapshot: &InventorySnapshot) -> bool {
        if !self.local_complete || !self.remote_complete || !snapshot.confirmed_trash_tombstone() {
            return false;
        }
        let (Some(local), Some(remote), Some(id)) = (
            &snapshot.baseline.local,
            &snapshot.baseline.remote,
            &snapshot.identity.remote_id,
        ) else {
            return false;
        };
        local.state == FileState::Absent
            && remote.state == FileState::Absent
            && remote.trashed == Evidence::Known(true)
            && snapshot
                .local_path
                .as_ref()
                .is_some_and(|p| !self.local.contains_key(p))
            && !self
                .local
                .values()
                .any(|l| l.identity == snapshot.identity.local_identity)
            && self.remote.get(id).is_some_and(|r| {
                // Trashing a Google ancestor can advance an already-trashed child's
                // revision. Only unchanged retained identity, structure and content
                // may remain retired; restored or changed descendants still block.
                crate::evidence::confirmed_remote_matches(&remote_state((*r).clone()), remote)
            })
    }

    /// Whether an entry of the scope may still be this incarnation. An inode that was used again
    /// is another one when both birth times are known and differ.
    fn present(&self, identity: &FileIdentity) -> bool {
        let Evidence::Known(old) = &identity.local_identity else {
            return false;
        };
        if self.former(identity) {
            return false;
        }
        identity_key(&identity.local_identity)
            .and_then(|key| self.incarnations.get(&key))
            .is_some_and(|entries| {
                entries.iter().any(|entry| {
                    !matches!((&entry.identity, old.birth_ns), (Evidence::Known(now), Some(before))
                        if now.birth_ns.is_some_and(|now| now != before))
                })
            })
    }

    /// Whether a later file has the inode of this item.
    fn former(&self, identity: &FileIdentity) -> bool {
        let item = identity.item_id.as_ref();
        item.is_some_and(|item| self.former.contains(item))
    }

    /// Whether the file with this inode is another one than the records that name it stand for.
    fn reused(&self, identity: &Evidence<crate::models::LocalIdentity>) -> bool {
        identity_key(identity).is_some_and(|key| self.recycled.contains(&key))
    }

    /// The one entry of the scope with this exact incarnation.
    fn only_entry(
        &self,
        identity: &Evidence<crate::models::LocalIdentity>,
    ) -> Option<&'a LocalObservation> {
        let mut entries = self
            .incarnations
            .get(&identity_key(identity)?)?
            .iter()
            .filter(|entry| &entry.identity == identity);
        let entry = *entries.next()?;
        entries.next().is_none().then_some(entry)
    }

    /// The record an incarnation stands for when several name it: the one whose confirmed place
    /// it is at, and otherwise the one confirmed last. A deleted item stands for nothing.
    pub(super) fn holder(
        &self,
        identity: &Evidence<crate::models::LocalIdentity>,
    ) -> Option<&'a InventorySnapshot> {
        let Evidence::Known(id) = identity else {
            return None;
        };
        let sharing = self
            .persisted_identities
            .get(&(identity_key(identity)?, id.birth_ns))?;
        if let [only] = sharing.as_slice() {
            return Some(&self.snapshots[*only]);
        }
        let entry = self.only_entry(identity)?;
        let mut live: Vec<_> = sharing
            .iter()
            .map(|position| &self.snapshots[*position])
            .filter(|snapshot| !snapshot.confirmed_trash_tombstone())
            .collect();
        if let Some(there) = live
            .iter()
            .find(|snapshot| snapshot.confirmed_at_path(entry.path.as_ref()))
        {
            return Some(there);
        }
        live.sort_by_key(|snapshot| {
            std::cmp::Reverse(snapshot.baseline.confirmed_at.map(|at| at.unix_millis))
        });
        match live.as_slice() {
            [] => None,
            [only] => Some(only),
            [last, before, ..] => {
                (last.baseline.confirmed_at != before.baseline.confirmed_at).then_some(last)
            }
        }
    }

    /// Where the incarnation of this item is the confirmed file of another one, which it
    /// replaced. The item itself is then as gone as if its file had been deleted.
    fn displaced(&self, identity: &FileIdentity) -> Option<&'a Path> {
        if !self.local_complete {
            return None;
        }
        let holder = self.holder(&identity.local_identity)?;
        let path = self.only_entry(&identity.local_identity)?.path.as_ref();
        path.filter(|_| {
            holder.identity.item_id != identity.item_id && holder.confirmed_at_path(path)
        })
    }

    fn locate(&self, identity: &FileIdentity) -> Option<&'a LocalObservation> {
        if self.holder(&identity.local_identity)?.identity.item_id != identity.item_id {
            return None;
        }
        self.only_entry(&identity.local_identity)
    }

    /// Whether the file of an item was found, and somewhere else than at `path`.
    fn left(&self, snapshot: &InventorySnapshot, path: Option<&Path>) -> bool {
        self.local_complete
            && self
                .locate(&snapshot.identity)
                .is_some_and(|entry| entry.path.as_ref() != path)
    }

    fn owned_once(&self, path: &Path) -> bool {
        self.owners
            .get(path)
            .is_some_and(|owners| owners.len() == 1)
    }

    /// The place in the service that a synchronized item has now, and the one that its file asks
    /// for.
    #[allow(clippy::type_complexity)]
    fn places(&self, id: &RemoteId) -> Option<((RemoteId, String), (RemoteId, String))> {
        let remote = self.remote.get(id)?;
        let (Evidence::Known(parents), Evidence::Known(name), Evidence::Known(mime)) =
            (&remote.parents, &remote.name, &remote.mime_type)
        else {
            return None;
        };
        let [parent] = parents.as_slice() else {
            return None;
        };
        let snapshot = self
            .snapshots
            .iter()
            .find(|snapshot| snapshot.identity.remote_id.as_ref() == Some(id))?;
        let entry = self.locate(&snapshot.identity)?;
        let path = entry.path.as_ref()?;
        let local = path.file_name()?.to_str()?;
        let wanted = match &entry.representation {
            Evidence::Known(crate::placeholder::LocalRepresentation::Placeholder(_)) => {
                local.strip_suffix(".dsync")?.to_owned()
            }
            _ => crate::providers::native::logical_name(local, mime)
                .unwrap_or_else(|| local.to_owned()),
        };
        let folder = path.parent()?;
        let destination = if folder.as_os_str().is_empty() {
            self.root
        } else {
            match self.local_parents.get(folder)?.as_slice() {
                [only] => only,
                _ => return None,
            }
        };
        Some((
            (parent.clone(), name.clone()),
            (destination.clone(), wanted),
        ))
    }

    /// How a file that was renamed here gets its name in the service while another item, renamed
    /// here too, still has it there. Items that wait for each other in a circle cannot all wait:
    /// the first of them gives way. Nothing is said about an item that does not leave.
    fn name_trade(&self, file: &File, wanted: &(RemoteId, String)) -> Option<NameTrade> {
        let id = file.identity.remote_id.as_ref()?;
        if !self.local_complete
            || !self.remote_complete
            || file.baseline.state != crate::inventory::models::BaselineState::Synced
            || file.remote.state != FileState::Present
            || file.remote.trashed != Evidence::Known(false)
        {
            return None;
        }
        let Evidence::Known(confirmed) = &file.baseline.remote.as_ref()?.name else {
            return None;
        };
        let other = |place: &(RemoteId, String), than: &RemoteId| {
            let there = self.matches.get(place)?;
            there.iter().find(|there| *there != than)
        };
        let aside = crate::projections::aside_name(confirmed, id);
        let is_aside = matches!((&file.remote.name, &aside), (Evidence::Known(name), Some(aside))
            if name == aside);
        let Some(first) = other(wanted, id) else {
            return is_aside.then(|| NameTrade::Take(wanted.1.clone()));
        };
        let wait = if is_aside {
            NameTrade::Hold
        } else {
            NameTrade::Wait
        };
        let mut members = vec![id];
        let mut next = first;
        loop {
            if next == id {
                break;
            }
            // A circle that this item only waits for is not its own.
            if members.contains(&next) {
                return Some(wait);
            }
            let left = self.places(next).filter(|(now, wants)| now != wants);
            let Some((_, wants)) = left else {
                return (is_aside || members.len() > 1).then_some(wait);
            };
            members.push(next);
            let Some(there) = other(&wants, next) else {
                return Some(wait);
            };
            next = there;
        }
        let gives_way = members.iter().min() == Some(&id);
        Some(match aside.filter(|_| gives_way && !is_aside) {
            Some(aside) => NameTrade::Aside(aside),
            None => wait,
        })
    }

    /// See [`super::models::Environment::misplaced`].
    fn misplaced(&self, file: &File, record: &InventorySnapshot) -> bool {
        let Some(path) = file.local.path.as_ref() else {
            return false;
        };
        let confirmed = record.baseline.local.as_ref();
        record.baseline.state == crate::inventory::models::BaselineState::Synced
            && file.local.state == FileState::Present
            && record.local_path.as_ref() != Some(path)
            && self
                .locate(&record.identity)
                .is_some_and(|entry| entry.path.as_ref() == Some(path))
            && self.vacant(path, &record.identity)
            && (self.owners.contains_key(path)
                || confirmed.is_some_and(|old| old.path.as_ref() == Some(path)))
    }

    /// Whether every other item recorded at `path` left it, so that this one may be there.
    fn vacant(&self, path: &Path, identity: &FileIdentity) -> bool {
        self.owners.get(path).is_none_or(|owners| {
            owners
                .iter()
                .map(|position| &self.snapshots[*position])
                .filter(|owner| owner.identity.item_id != identity.item_id)
                .all(|owner| self.left(owner, Some(path)))
        })
    }

    /// Whether nothing is at the former `path` of an item, or the file of another item is.
    fn passed_on(&self, path: &Path, identity: &FileIdentity) -> bool {
        self.local.get(path).is_none_or(|entry| {
            self.holder(&entry.identity).is_some_and(|holder| {
                holder.identity.item_id != identity.item_id
                    && self.locate(&holder.identity).is_some()
            })
        })
    }

    fn new(
        captures: &'a Captures,
        snapshots: &'a [InventorySnapshot],
        root: &'a RemoteId,
        rules: NameRules,
        on_demand: bool,
        pairing: Pairing,
        trace: Trace<'_>,
    ) -> Self {
        let local = captures.locals(trace);
        let remote = captures.remotes(trace);
        let local_complete = captures
            .local
            .as_ref()
            .is_some_and(|c| c.coverage == ObservationCoverage::Complete);
        let remote_complete = captures
            .remote
            .as_ref()
            .is_some_and(|c| c.coverage == ObservationCoverage::Complete)
            && remote
                .values()
                .all(|entry| !matches!(entry.state, FileState::Unknown | FileState::Unavailable))
            && snapshots
                .iter()
                .filter_map(|snapshot| snapshot.identity.remote_id.as_ref())
                .all(|id| remote.contains_key(id));
        let mut local_indexes = trace.batch(Work::Index, local.len() * 2);
        let mut incarnations: BTreeMap<IdentityKey, Vec<&LocalObservation>> = BTreeMap::new();
        for entry in local.values() {
            local_indexes.advance();
            if let Some(key) = identity_key(&entry.identity) {
                incarnations.entry(key).or_default().push(*entry);
            }
        }
        local_indexes.finish();
        let mut local_names: BTreeMap<Path, Vec<String>> = BTreeMap::new();
        for path in local.keys() {
            if let (Some(parent), Some(name)) = (
                path.parent(),
                path.file_name().and_then(|name| name.to_str()),
            ) {
                local_names
                    .entry(parent.to_path_buf())
                    .or_default()
                    .push(name.to_owned());
            }
        }
        let mut folded_local: BTreeMap<_, usize> = BTreeMap::new();
        let mut folded_remote: BTreeMap<_, Vec<&str>> = BTreeMap::new();
        if !rules.case_sensitive() {
            for (parent, name) in local_names
                .iter()
                .flat_map(|(parent, names)| names.iter().map(move |name| (parent, name)))
            {
                *folded_local
                    .entry((parent.clone(), rules.folded(name)))
                    .or_default() += 1;
            }
            for entry in remote.values() {
                if entry.state != FileState::Present {
                    continue;
                }
                if let (Evidence::Known(parents), Evidence::Known(name)) =
                    (&entry.parents, &entry.name)
                {
                    for parent in parents {
                        folded_remote
                            .entry((parent.clone(), rules.folded(name)))
                            .or_default()
                            .push(name);
                    }
                }
            }
        }
        let local_names: BTreeMap<Path, Arc<[String]>> = local_names
            .into_iter()
            .map(|(parent, mut names)| {
                names.sort();
                names.dedup();
                (parent, names.into())
            })
            .collect();
        let mut inventory_indexes = trace.batch(Work::Index, snapshots.len() * 2);
        let mut owners = BTreeMap::new();
        let mut persisted_identities = BTreeMap::new();
        let mut recycled = BTreeSet::new();
        let mut former = BTreeSet::new();
        let mut inventory_associations = BTreeSet::new();
        for (position, snapshot) in snapshots.iter().enumerate() {
            inventory_indexes.advance();
            if let Some(path) = snapshot
                .local_path
                .as_ref()
                .filter(|_| !snapshot.confirmed_trash_tombstone())
            {
                owners
                    .entry(path.clone())
                    .or_insert_with(Vec::new)
                    .push(position);
            }
            if let Some(key) = identity_key(&snapshot.identity.local_identity) {
                let entries = incarnations.get(&key).map_or(&[][..], Vec::as_slice);
                let old = snapshot.baseline.local.as_ref();
                if matches!((entries, old), ([entry], Some(old))
                    if entry.path != old.path
                        && crate::evidence::recycled(&local_state((*entry).clone()), old))
                {
                    recycled.insert(key);
                    former.extend(snapshot.identity.item_id.clone());
                } else if let Evidence::Known(identity) = &snapshot.identity.local_identity {
                    persisted_identities
                        .entry((key, identity.birth_ns))
                        .or_insert_with(Vec::new)
                        .push(position);
                }
            }
            if let (Some(id), Some(baseline)) = (
                &snapshot.identity.remote_id,
                snapshot.baseline.remote.as_ref(),
            ) {
                if snapshot.baseline.state == crate::inventory::models::BaselineState::Synced
                    && snapshot.baseline.local.is_some()
                    && baseline.id.as_ref() == Some(id)
                    && matches!(&snapshot.identity.local_identity, Evidence::Known(_))
                {
                    inventory_associations.insert(id.clone());
                }
            }
        }
        let mut grouped: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for snapshot in snapshots {
            inventory_indexes.advance();
            if let Some(id) = &snapshot.identity.remote_id {
                grouped.entry(id).or_default().push(snapshot);
            }
        }
        inventory_indexes.finish();
        recycled.retain(|key| !persisted_identities.contains_key(&(*key, None)));
        let mut associations = trace.batch(Work::Index, grouped.len());
        let mut associated = BTreeMap::from([(root.clone(), Path::new())]);
        let mut local_parents: BTreeMap<Path, Vec<RemoteId>> = BTreeMap::new();
        for (id, records) in grouped {
            associations.advance();
            if records.len() != 1 {
                continue;
            }
            let snapshot = records[0];
            let current = identity_key(&snapshot.identity.local_identity)
                .and_then(|key| incarnations.get(&key))
                .map(|entries| {
                    entries
                        .iter()
                        .filter(|entry| entry.identity == snapshot.identity.local_identity)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let Some(l) = current.first().filter(|_| current.len() == 1) else {
                continue;
            };
            let Some(path) = l.path.as_ref() else {
                continue;
            };
            let Some(r) = remote.get(id) else {
                continue;
            };
            if snapshot.baseline.state == crate::inventory::models::BaselineState::Synced
                && !snapshot.pending_operations.iter().any(|op| {
                    matches!(
                        op.state,
                        crate::inventory::models::OperationState::Pending
                            | crate::inventory::models::OperationState::Running
                            | crate::inventory::models::OperationState::AppliedUnconfirmed
                    )
                })
                && l.kind == Evidence::Known(FileKind::Directory)
                && matches!((&l.identity,&snapshot.identity.local_identity),(Evidence::Known(a),Evidence::Known(b)) if a == b)
                && r.state == FileState::Present
                && r.trashed == Evidence::Known(false)
                && matches!(&r.mime_type, Evidence::Known(mime) if crate::providers::kind(mime) == crate::providers::RemoteKind::Directory)
            {
                associated.insert(id.clone(), path.clone());
                local_parents
                    .entry(path.clone())
                    .or_default()
                    .push(id.clone());
            }
        }
        associations.finish();
        let by_remote: BTreeMap<_, _> = snapshots
            .iter()
            .filter_map(|snapshot| {
                snapshot
                    .identity
                    .remote_id
                    .as_ref()
                    .map(|id| (id, snapshot))
            })
            .collect();
        let registered = by_remote.keys().copied().collect();
        let mut names: BTreeMap<_, _> = remote
            .iter()
            .filter_map(|(id, entry)| {
                let snapshot = by_remote.get(id).copied();
                let deferred = snapshot.is_some_and(|s| {
                    s.baseline.projection
                        == Some(crate::inventory::models::ProjectionKind::RemoteOnlyShortcut)
                }) || (on_demand
                    && snapshot.is_none_or(|s| {
                        s.baseline.state != crate::inventory::models::BaselineState::Synced
                    }));
                match (&entry.name, &entry.mime_type) {
                    (Evidence::Known(name), Evidence::Known(mime)) => {
                        crate::placeholder::local_name(name, mime, deferred)
                            .map(|name| (id.clone(), name))
                    }
                    _ => None,
                }
            })
            .collect();
        let mut remote_indexes = trace.batch(Work::Index, remote.len());
        let mut matches: BTreeMap<_, Vec<_>> = BTreeMap::new();
        let mut siblings: BTreeMap<RemoteId, (Vec<String>, Vec<RemoteId>)> = BTreeMap::new();
        let mut projected = projected_paths(&remote, root, &names);
        let mut paired = false;
        if on_demand && (pairing.former || pairing.present) {
            // A former connection may have left the content itself, downloaded or created
            // here. The identical file represents the item, not a new placeholder beside it.
            // In a folder chosen with its files, one with other content does too: as without
            // on-demand access, both are then in conflict for the user to decide.
            for (id, path) in &mut projected {
                let snapshot = by_remote.get(id);
                let unsettled = snapshot.is_none_or(|snapshot| {
                    snapshot.baseline.state != crate::inventory::models::BaselineState::Synced
                        && snapshot.baseline.projection
                            != Some(crate::inventory::models::ProjectionKind::RemoteOnlyShortcut)
                });
                let Some(entry) = remote.get(id).filter(|_| unsettled) else {
                    continue;
                };
                let Ok(content) = crate::placeholder::content_path(path) else {
                    continue;
                };
                let (Some(held), Evidence::Known(name)) = (local.get(&content), &entry.name) else {
                    continue;
                };
                let present = pairing.present && held.kind == Evidence::Known(FileKind::Regular);
                paired |= present;
                if present
                    || (pairing.former
                        && snapshot.is_none()
                        && crate::evidence::equivalent(
                            &local_state((*held).clone()),
                            &remote_state((*entry).clone()),
                        ))
                {
                    names.insert(id.clone(), name.clone());
                    *path = content;
                }
            }
        }
        let mut projected_matches: BTreeMap<_, Vec<_>> = BTreeMap::new();
        let mut candidates: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (id, entry) in &remote {
            remote_indexes.advance();
            if entry.state == FileState::Present && entry.trashed == Evidence::Known(false) {
                if let (Evidence::Known(parents), Evidence::Known(name)) =
                    (&entry.parents, &entry.name)
                {
                    if parents.len() == 1 {
                        let (names, associations) = siblings.entry(parents[0].clone()).or_default();
                        names.push(name.clone());
                        if inventory_associations.contains(id) {
                            associations.push(id.clone());
                        }
                    }
                }
            }
            if entry.state != FileState::Present || entry.trashed != Evidence::Known(false) {
                continue;
            }
            if let (Evidence::Known(parents), Evidence::Known(name)) = (&entry.parents, &entry.name)
            {
                if parents.len() == 1 {
                    if let Evidence::Known(_) = &entry.mime_type {
                        if let Some(name) = names.get(id).cloned() {
                            projected_matches
                                .entry((parents[0].clone(), name))
                                .or_default()
                                .push(id.clone());
                        }
                    }
                    matches
                        .entry((parents[0].clone(), name.clone()))
                        .or_default()
                        .push(id.clone());
                }
            }
            if let Some(path) = projected.get(id) {
                candidates.entry(path.clone()).or_default().push(*entry);
            }
        }
        remote_indexes.finish();
        let siblings: BTreeMap<RemoteId, Siblings> = siblings
            .into_iter()
            .map(|(parent, (mut names, mut associations))| {
                names.sort();
                names.dedup();
                associations.sort();
                associations.dedup();
                (parent, (names.into(), associations.into()))
            })
            .collect();
        let mut view = Self {
            paired_all: !paired,
            root,
            names,
            snapshots,
            captures,
            local,
            remote,
            siblings,
            local_names,
            associated,
            registered,
            local_parents,
            matches,
            projected,
            candidates,
            projected_matches,
            incarnations,
            owners,
            persisted_identities,
            recycled,
            former,
            resettled: BTreeMap::new(),
            local_complete,
            remote_complete,
            rules,
            folded_local,
            folded_remote,
        };
        view.resettled = view.resettle();
        view
    }

    /// The path an item was left without, when nothing else tells where its file went: the
    /// confirmed file is nowhere in the scope while the remote item is still there. Whether that one
    /// changed too is for the comparison to tell, as for any other edited file.
    fn vacated(&self, snapshot: &'a InventorySnapshot) -> Option<&'a Path> {
        let path = snapshot.local_path.as_ref()?;
        let baseline = &snapshot.baseline;
        let (old_local, old_remote) = (baseline.local.as_ref()?, baseline.remote.as_ref()?);
        let known = matches!(snapshot.identity.local_identity, Evidence::Known(_));
        (known
            && !self.local.contains_key(path)
            && self.owned_once(path)
            && !self.present(&snapshot.identity)
            && !self.former(&snapshot.identity)
            && baseline.state == crate::inventory::models::BaselineState::Synced
            && old_local.state == FileState::Present
            && old_local.path.as_ref() == Some(path)
            && old_local.kind == Evidence::Known(FileKind::Regular)
            && old_local.representation
                == Evidence::Known(crate::placeholder::LocalRepresentation::Content)
            && old_remote.id == snapshot.identity.remote_id
            && old_remote
                .id
                .as_ref()
                .and_then(|id| self.remote.get(id))
                .is_some_and(|remote| {
                    remote.state == FileState::Present
                        && remote.trashed == Evidence::Known(false)
                        && matches!(&remote.mime_type, Evidence::Known(mime)
                            if crate::providers::kind(mime)
                                == crate::providers::RemoteKind::Binary)
                }))
        .then_some(path)
    }

    /// Whether a file belongs to no item yet, so that it may be the edited file of one.
    fn unclaimed(&self, entry: &LocalObservation) -> bool {
        let (Some(path), Evidence::Known(identity)) = (&entry.path, &entry.identity) else {
            return false;
        };
        entry.kind == Evidence::Known(FileKind::Regular)
            && entry.representation
                == Evidence::Known(crate::placeholder::LocalRepresentation::Content)
            && !self.owners.contains_key(path)
            && self.only_entry(&entry.identity).is_some()
            && identity_key(&entry.identity).is_some_and(|key| {
                !self
                    .persisted_identities
                    .contains_key(&(key, identity.birth_ns))
            })
    }

    /// Whether `entry` stands where an item was registered that was never sent, whose own file
    /// is gone, and belongs to nothing else.
    fn takes_place(&self, identity: &FileIdentity, path: &Path, entry: &LocalObservation) -> bool {
        self.local_complete
            && self.remote_complete
            && matches!(&identity.local_identity, Evidence::Known(_))
            && self.owned_once(path)
            && !self.present(identity)
            && matches!(
                entry.kind,
                Evidence::Known(FileKind::Regular | FileKind::Directory)
            )
            && self.only_entry(&entry.identity).is_some()
            && self.snapshots.iter().any(|snapshot| {
                snapshot.identity.item_id == identity.item_id && snapshot.never_sent()
            })
    }

    /// Finds the files that were saved by replacement and moved before the item was seen with
    /// its new file. They have neither the identity nor the path of the item, but either they
    /// were renamed from that path or the folder of the item moved and has them in its place.
    fn resettle(&self) -> BTreeMap<&'a ItemId, &'a LocalObservation> {
        if !self.local_complete || !self.remote_complete {
            return BTreeMap::new();
        }
        let vacated: BTreeMap<&Path, &InventorySnapshot> = self
            .snapshots
            .iter()
            .filter_map(|snapshot| Some((self.vacated(snapshot)?, snapshot)))
            .collect();
        if vacated.is_empty() {
            return BTreeMap::new();
        }
        let mut found: BTreeMap<&ItemId, Vec<&LocalObservation>> = BTreeMap::new();
        let mut taken = BTreeSet::new();
        for entry in self.local.values() {
            let origins = entry.origins.as_deref().unwrap_or_default();
            // What it was renamed from last says the most about what it is.
            let last = origins.iter().rev().find_map(|path| vacated.get(path));
            let item = last.and_then(|snapshot| snapshot.identity.item_id.as_ref());
            if let Some(item) = item.filter(|_| self.unclaimed(entry)) {
                found.entry(item).or_default().push(entry);
                taken.insert(&entry.path);
            }
        }
        for (path, snapshot) in vacated {
            let parent = snapshot.baseline.remote.as_ref().map(|old| &old.parents);
            let Some(Evidence::Known(parents)) = parent else {
                continue;
            };
            let ([parent], Some(name)) = (parents.as_slice(), path.file_name()) else {
                continue;
            };
            // The top of the tree is never anywhere else.
            let folder = self.associated.get(parent);
            let folder = folder.filter(|folder| !folder.as_os_str().is_empty());
            let entry = folder.and_then(|folder| self.local.get(&folder.join(name)));
            if let (Some(entry), Some(item)) = (entry, &snapshot.identity.item_id) {
                if !taken.contains(&entry.path)
                    && !found.contains_key(item)
                    && self.unclaimed(entry)
                {
                    found.insert(item, vec![entry]);
                }
            }
        }
        found
            .into_iter()
            .filter_map(|(item, entries)| match entries.as_slice() {
                [entry] => Some((item, *entry)),
                _ => None,
            })
            .collect()
    }

    fn resettled_at(&self, entry: &LocalObservation) -> bool {
        self.resettled
            .values()
            .any(|found| found.path == entry.path)
    }
}
/// A newly relocated parent's durable path must be confirmed before its descendants. Otherwise a
/// child's unmet parent precondition can repeatedly invalidate the whole batch.
pub(super) fn sort<T: std::borrow::Borrow<File>>(files: &mut [T]) {
    files.sort_by_cached_key(|file| {
        let file = file.borrow();
        (
            file.local
                .path
                .as_ref()
                .map_or(usize::MAX, |p| p.components().count()),
            file.identity.item_id.is_none(),
        )
    });
}

fn same_evidence(previous: &ScopeCapture, incoming: &ScopeCapture, trace: Trace<'_>) -> bool {
    if previous.coverage != ObservationCoverage::Complete
        || incoming.coverage != ObservationCoverage::Complete
    {
        return false;
    }
    let total = match &incoming.entries {
        CaptureEntries::Local(entries) => entries.len(),
        CaptureEntries::Remote(entries) => entries.len(),
    };
    let mut comparison = trace.batch(Work::Compare, total);
    let equal = match (&previous.entries, &incoming.entries) {
        (CaptureEntries::Local(a), CaptureEntries::Local(b)) => {
            a.len() == b.len()
                && a.iter().zip(b.iter()).all(|(a, b)| {
                    comparison.advance();
                    a.same_evidence(b)
                })
        }
        (CaptureEntries::Remote(a), CaptureEntries::Remote(b)) => {
            a.len() == b.len()
                && a.iter().zip(b.iter()).all(|(a, b)| {
                    comparison.advance();
                    a.same_evidence(b)
                })
        }
        _ => false,
    };
    comparison.finish();
    equal
}

impl Captures {
    /// Drops everything derived from the captures.
    pub(super) fn forget(&mut self) {
        self.consolidated = None;
        self.delivered = None;
    }

    fn complete(&self) -> bool {
        [&self.local, &self.remote].iter().all(|capture| {
            capture
                .as_ref()
                .is_some_and(|c| c.coverage == ObservationCoverage::Complete)
        })
    }

    /// Whether the evidence of the whole scope is complete, as [`View`] requires it: both
    /// captures, the state of every remote item, and a remote item for every record's.
    fn settled(&self, records: &[InventorySnapshot]) -> bool {
        let Some(CaptureEntries::Remote(remotes)) = self.remote.as_ref().map(|c| &c.entries) else {
            return false;
        };
        let known: std::collections::HashSet<_> = remotes
            .iter()
            .filter_map(|entry| entry.remote_id.as_ref())
            .collect();
        self.complete()
            && !remotes
                .iter()
                .any(|entry| matches!(entry.state, FileState::Unknown | FileState::Unavailable))
            && records
                .iter()
                .filter_map(|record| record.identity.remote_id.as_ref())
                .all(|id| known.contains(id))
    }

    /// A round with every File of the scope.
    fn whole_round(&mut self, basis: Basis, files: Vec<Arc<File>>) -> Round {
        let members = Members::of(&files, self.local.as_ref()).into();
        #[cfg(test)]
        if VERIFY_PARTS.load(std::sync::atomic::Ordering::Relaxed) {
            self.whole.clone_from(&files);
        }
        self.recent.clear();
        let view = match basis {
            Basis::Facts(mut facts) => {
                Arc::make_mut(&mut facts).view = self.rounds;
                self.delivered = Some(facts);
                Some(self.rounds)
            }
            Basis::Version(_) => {
                self.delivered = None;
                None
            }
        };
        Round {
            files,
            members,
            view,
        }
    }

    /// Stamps the current captures' generations and epochs on `files`. A File
    /// still shared with a reader is copied first, so readers never see it change.
    fn republish(&self, files: &mut [Arc<File>], trace: Trace<'_>) {
        let mut reuse = trace.batch(Work::Reuse, files.len());
        let local = self.local.as_ref().unwrap();
        let remote = self.remote.as_ref().unwrap();
        for file in files.iter_mut() {
            let file = Arc::make_mut(file);
            let observations = &mut file.observations;
            observations.local_generation = Some(local.generation);
            observations.remote_generation = Some(remote.generation);
            observations.local_epoch = Some(local.collect_epoch);
            observations.remote_epoch = Some(remote.collect_epoch);
            observations.observed_at = local.observed_at;
            reuse.advance();
        }
        reuse.finish();
    }

    pub(super) fn locals(&self, trace: Trace<'_>) -> BTreeMap<Path, &LocalObservation> {
        match self.local.as_ref().map(|c| &c.entries) {
            Some(CaptureEntries::Local(entries)) => {
                let mut batch = trace.batch(Work::Index, entries.len());
                let index = entries
                    .iter()
                    .inspect(|_| batch.advance())
                    .filter_map(|e| e.path.clone().map(|p| (p, &**e)))
                    .collect();
                batch.finish();
                index
            }
            _ => BTreeMap::new(),
        }
    }
    pub(super) fn remotes(&self, trace: Trace<'_>) -> BTreeMap<RemoteId, &RemoteObservation> {
        match self.remote.as_ref().map(|c| &c.entries) {
            Some(CaptureEntries::Remote(entries)) => {
                let mut batch = trace.batch(Work::Index, entries.len());
                let index = entries
                    .iter()
                    .inspect(|_| batch.advance())
                    .filter_map(|e| e.remote_id.clone().map(|id| (id, &**e)))
                    .collect();
                batch.finish();
                index
            }
            _ => BTreeMap::new(),
        }
    }
    /// Every captured observation, local ones first, with their count.
    fn observations(&self) -> (usize, impl Iterator<Item = Captured<'_>> + '_) {
        let locals = match self.local.as_ref().map(|c| &c.entries) {
            Some(CaptureEntries::Local(entries)) => entries.as_slice(),
            _ => &[],
        };
        let remotes = match self.remote.as_ref().map(|c| &c.entries) {
            Some(CaptureEntries::Remote(entries)) => entries.as_slice(),
            _ => &[],
        };
        // The first capture is the initial scan; the ones that follow observe changes to it.
        let source = if self.local.as_ref().is_some_and(|c| c.generation > 1) {
            LocalObservationSource::Watcher
        } else {
            LocalObservationSource::Scanner
        };
        let local = locals.iter().map(move |data| Captured::Local(source, data));
        (
            locals.len() + remotes.len(),
            local.chain(remotes.iter().map(|data| Captured::Remote(data))),
        )
    }
}
/// One observation of a retained capture.
enum Captured<'a> {
    Local(LocalObservationSource, &'a LocalObservation),
    Remote(&'a RemoteObservation),
}
impl Captured<'_> {
    fn to_owned(&self) -> Observation {
        match *self {
            Self::Local(source, data) => Observation::Local {
                source,
                data: data.clone(),
            },
            Self::Remote(data) => Observation::Remote(data.clone()),
        }
    }
}
fn valid_name(name: &str) -> bool {
    crate::projections::valid_name(name)
}

/// Projects a captured forest with an iterative, memoized depth-first traversal.
///
/// Each identity has one parent and must reach the configured root through present
/// directories. A gray entry is recorded as `None` before visiting its parent;
/// encountering it again rejects a cycle and every dependent projection. Missing
/// parents and unsupported names also remain unprojectable, never absent.
///
/// Tree invariants follow Kleppmann et al., *A Highly-Available Move Operation for
/// Replicated Trees* (2022), <https://martin.kleppmann.com/papers/move-op.pdf>.
/// This is validation of observed state, not their operation-log CRDT. Every edge
/// is visited once; ordered indexes cost O((V+E) log V), plus the size of emitted
/// paths. The explicit stack uses O(V) space and has no arbitrary depth cutoff.
pub(super) fn projected_paths(
    entries: &BTreeMap<RemoteId, &RemoteObservation>,
    root: &RemoteId,
    names: &BTreeMap<RemoteId, String>,
) -> BTreeMap<RemoteId, Path> {
    let mut memo: BTreeMap<RemoteId, Option<Path>> = BTreeMap::new();
    for start in entries.keys() {
        let mut stack = Vec::new();
        let mut current = start.clone();
        let mut path = loop {
            if &current == root {
                break Some(Path::new());
            }
            if let Some(path) = memo.get(&current) {
                break path.clone();
            }
            memo.insert(current.clone(), None);
            let Some(entry) = entries.get(&current) else {
                break None;
            };
            let (Evidence::Known(name), Evidence::Known(parents)) = (&entry.name, &entry.parents)
            else {
                break None;
            };
            if entry.state != FileState::Present
                || entry.trashed != Evidence::Known(false)
                || !valid_name(name)
                || !names.contains_key(&current)
                || parents.len() != 1
            {
                break None;
            }
            if &parents[0] != root
                && !entries.get(&parents[0]).is_some_and(|parent| {
                    parent.state == FileState::Present
                        && matches!(&parent.mime_type, Evidence::Known(mime)
                    if crate::providers::kind(mime) == crate::providers::RemoteKind::Directory)
                })
            {
                break None;
            }
            stack.push(current);
            current = parents[0].clone();
        };
        while let Some(id) = stack.pop() {
            path = path.map(|parent| parent.join(&names[&id]));
            memo.insert(id, path.clone());
        }
    }
    memo.into_iter()
        .filter_map(|(id, path)| path.map(|path| (id, path)))
        .collect()
}

pub(super) fn validate_stored_paths(snapshot: &InventorySnapshot) -> Result<(), ContextError> {
    if let Some(local) = &snapshot.baseline.local {
        if let Some(path) = &local.path {
            validate_relative_path(path)?;
        }
        if let Evidence::Known(parent) = &local.parent {
            validate_relative_path(parent)?;
        }
    }
    Ok(())
}

fn shared(files: Vec<File>) -> Vec<Arc<File>> {
    files.into_iter().map(Arc::new).collect()
}
