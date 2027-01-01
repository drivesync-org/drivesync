//! Reconciles disposable work against current normalized candidates, retaining durable work.
//!
//! Both completed source rounds must cover the effect epoch. Their candidate union
//! includes every Inventory record, including journal/conflict/tombstone facts, not
//! just material paths. A transient wait without any current candidate or owned
//! path is obsolete irrespective of its old reason or provisional identity. Durable
//! recovery and conflict conditions are never retired by this algorithm. Explicitly tracked
//! unbound lookup ambiguity has no durable record and may retire only after complete absence. With
//! conditional fair delivery and stable complete evidence, superseded work vanishes
//! without a path-specific retry or a second synchronization decision maker.
use super::{key, same_item, Source};
use crate::{
    detectors::{File, Members},
    inventory::models::OperationState,
    models::ItemId,
    synchronization::{SynchronizationIssueKind, SynchronizationItem, SynchronizationPending},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};

/// Sent after the files of a normalized scope capture have entered the worker queue. The
/// members name every item of the scope, also those whose file was not delivered again; their
/// paths include both observed entries and locations still owned by Inventory records.
pub(crate) struct CompletedRound {
    pub source: Source,
    pub epoch: Option<u64>,
    pub members: Arc<Members>,
    /// Names the round for [`super::ledger::Ledger`].
    pub view: Option<u64>,
}

/// Disposable waits cannot erase durable conflicts or recovery evidence.
pub(super) fn transient(kind: SynchronizationIssueKind) -> bool {
    matches!(
        kind,
        SynchronizationIssueKind::Deferred
            | SynchronizationIssueKind::DeferredFor(_)
            | SynchronizationIssueKind::PreconditionFailed
    )
}

/// Whether an item is known only by its local path. A remote round repeats such an item from the
/// local capture it was assembled with, which may be older than the latest one, and an unchanged
/// remote read is not delivered again to correct it. Only the local round decides its absence.
fn local_only(item: &SynchronizationItem) -> bool {
    item.item_id.is_none() && item.remote_id.is_none()
}

/// Verdicts about an item as it is, such as a name or a reference without its document. They end
/// with the item: what a record or either replica still holds is a candidate and keeps them.
fn unsupported(kind: SynchronizationIssueKind) -> bool {
    matches!(kind, SynchronizationIssueKind::Unsupported(_))
}

/// A failure of an item that was not registered yet. Nothing but its path names it, so it ends
/// once no complete round finds a file or a record there: the file was moved or deleted.
fn unregistered_failure(pending: &SynchronizationPending) -> bool {
    pending.issue.kind == SynchronizationIssueKind::OperationFailed && local_only(&pending.item)
}

#[derive(Default)]
pub(super) struct Reconciliation {
    unbound_ambiguities: BTreeSet<SynchronizationItem>,
    local: Option<u64>,
    remote: Option<u64>,
    local_items: Arc<Members>,
    remote_items: Arc<Members>,
}
impl Reconciliation {
    pub(super) fn track_unbound_ambiguity(&mut self, item: &SynchronizationItem) {
        self.unbound_ambiguities.insert(key(item));
    }
    pub(super) fn forget_unbound_ambiguity(&mut self, item: &SynchronizationItem) {
        self.unbound_ambiguities.retain(|old| !same_item(old, item));
    }
    pub(super) fn retain_ambiguities(
        &mut self,
        pending: &super::item_map::ItemMap<SynchronizationPending>,
    ) {
        self.unbound_ambiguities
            .retain(|item| pending.contains_key(item));
    }
    pub(super) fn invalidate(&mut self, source: Source) {
        match source {
            Source::Local => self.local = None,
            Source::Remote => self.remote = None,
        }
    }
    pub(super) fn complete(&mut self, round: CompletedRound) {
        match round.source {
            Source::Local => {
                self.local = round.epoch;
                self.local_items = round.members;
            }
            Source::Remote => {
                self.remote = round.epoch;
                self.remote_items = round.members;
            }
        }
    }
    /// Whether either replica's latest round delivered a File for this item.
    pub(super) fn retains_item(&self, id: &ItemId) -> bool {
        self.local_items.items.contains(id) || self.remote_items.items.contains(id)
    }
    /// Whether completed rounds cover `epoch`; a remote round is current from `remote` on.
    pub(super) fn current(&self, epoch: u64, remote: u64) -> bool {
        matches!((self.local, self.remote), (Some(local), Some(round)) if local >= epoch && round >= remote)
    }
    pub(super) fn obsolete(
        &self,
        pending: &SynchronizationPending,
        epoch: u64,
        remote: u64,
    ) -> bool {
        let (Some(local_epoch), Some(remote_epoch)) = (self.local, self.remote) else {
            return false;
        };
        local_epoch >= epoch
            && remote_epoch >= remote
            && (transient(pending.issue.kind)
                || unsupported(pending.issue.kind)
                || unregistered_failure(pending)
                || (pending.issue.kind == SynchronizationIssueKind::Conflict
                    && self.unbound_ambiguities.contains(&key(&pending.item))))
            && !contains(&self.local_items, &pending.item)
            && (local_only(&pending.item) || !contains(&self.remote_items, &pending.item))
            && (!local_only(&pending.item)
                || pending
                    .item
                    .local_path
                    .as_ref()
                    .is_some_and(|path| !path.as_os_str().is_empty()))
    }
}

/// Whether an item is among the members of a round. A path reused by another identity cannot
/// keep an old identified transient intent alive.
pub(super) fn contains(members: &Members, item: &SynchronizationItem) -> bool {
    if let Some(id) = &item.item_id {
        return members.items.contains(id);
    }
    if let Some(id) = &item.remote_id {
        return members.remotes.contains(id);
    }
    item.local_path
        .as_ref()
        .is_some_and(|path| members.paths.contains(path))
}

struct Failure {
    input: File,
    attempts: u32,
    /// Effects cancelled by newer observations before they were applied.
    invalidations: u32,
    retry_at: Option<Instant>,
    /// Whether fresh evidence was already requested for this deadline.
    announced: bool,
}
/// Shortest wait between two requests for fresh evidence, so that many failures with
/// close deadlines share one delivery of the scope.
const RETRY_SPACING: Duration = Duration::from_secs(5);
/// Cancelled effects planned again at once. An observation that arrives during an effect makes
/// the next plan current; an effect cancelled again and again on the same evidence is refused.
const IMMEDIATE_REPLANS: u32 = 3;
/// Refusals of the same evidence after which its precondition is a failure to be shown.
const REFUSALS: u32 = 3;
/// A failed execution cannot trigger unlimited new executions on unchanged evidence.
///
/// A retry needs its item delivered again, and sources do not deliver unchanged reads.
/// The worker therefore waits for [`Retries::deadline`] and requests fresh evidence then.
#[derive(Default)]
pub(super) struct Retries {
    failures: BTreeMap<SynchronizationItem, Failure>,
    announced: Option<Instant>,
}
impl Retries {
    /// When fresh evidence must next be requested for a failed item.
    pub(super) fn deadline(&self) -> Option<Instant> {
        let next = self
            .failures
            .values()
            .filter(|failure| !failure.announced)
            .filter_map(|failure| failure.retry_at)
            .min()?;
        Some(
            self.announced
                .map_or(next, |last| next.max(last + RETRY_SPACING)),
        )
    }
    /// Records that fresh evidence was requested for every retry due at `now`.
    pub(super) fn announce(&mut self, now: Instant) {
        self.announced = Some(now);
        for failure in self.failures.values_mut() {
            failure.announced |= failure.retry_at.is_some_and(|deadline| now >= deadline);
        }
    }
    pub(super) fn ready(&mut self, item: &SynchronizationItem, input: &File, now: Instant) -> bool {
        let k = key(item);
        let Some(previous) = self.failures.get(&k) else {
            return true;
        };
        if !same_evidence(&previous.input, input) {
            self.failures.remove(&k);
            return true;
        }
        previous.retry_at.is_some_and(|deadline| now >= deadline)
    }
    pub(super) fn failed(
        &mut self,
        item: &SynchronizationItem,
        input: &File,
        retryable: bool,
        now: Instant,
    ) {
        let k = key(item);
        let attempts = self
            .failures
            .get(&k)
            .filter(|old| same_evidence(&old.input, input))
            .map_or(1, |old| old.attempts.saturating_add(1));
        let retry_at = retryable.then(|| now + backoff(attempts));
        self.record(
            k,
            Failure {
                input: input.clone(),
                attempts,
                invalidations: 0,
                retry_at,
                announced: false,
            },
        );
    }
    /// Whether one more refusal of this evidence may still come from a view of the replicas
    /// that was not refreshed yet.
    pub(super) fn may_be_outdated(&self, item: &SynchronizationItem, input: &File) -> bool {
        self.failures
            .get(&key(item))
            .filter(|old| same_evidence(&old.input, input))
            .is_none_or(|old| old.attempts + 1 < REFUSALS)
    }
    /// Records an effect cancelled because its evidence was no longer current.
    pub(super) fn invalidated(&mut self, item: &SynchronizationItem, input: &File, now: Instant) {
        let k = key(item);
        let invalidations = self
            .failures
            .get(&k)
            .filter(|old| same_evidence(&old.input, input))
            .map_or(1, |old| old.invalidations.saturating_add(1));
        self.resolved(item);
        let waits = invalidations.saturating_sub(IMMEDIATE_REPLANS);
        self.record(
            k,
            Failure {
                input: input.clone(),
                attempts: 0,
                invalidations,
                retry_at: Some(if waits == 0 {
                    now
                } else {
                    now + backoff(waits)
                }),
                // The cancellation itself already requested fresh evidence.
                announced: waits == 0,
            },
        );
    }
    fn record(&mut self, k: SynchronizationItem, mut failure: Failure) {
        if self.failures.len() >= 4096 && !self.failures.contains_key(&k) {
            self.failures.pop_first();
        }
        failure.input.pending_operations.retain(|operation| {
            matches!(
                operation.state,
                OperationState::Pending
                    | OperationState::Running
                    | OperationState::AppliedUnconfirmed
            )
        });
        self.failures.insert(k, failure);
    }
    /// Forgets every wait and refusal, so each failed item may be tried once more on the same
    /// evidence. Only the user's request justifies it.
    pub(super) fn clear(&mut self) {
        self.failures.clear();
    }
    pub(super) fn resolved(&mut self, item: &SynchronizationItem) {
        self.failures.retain(|old, _| !same_item(old, item));
    }
}
fn backoff(attempts: u32) -> Duration {
    let doublings = attempts.saturating_sub(1).min(4);
    Duration::from_secs((5u64 << doublings).min(60))
}
fn same_evidence(a: &File, b: &File) -> bool {
    // Generations, Inventory revisions and terminal journal receipts change after a failure
    // without supplying new actionable evidence. Active recovery records still invalidate it.
    a.identity == b.identity
        && a.registration_id == b.registration_id
        && a.local == b.local
        && a.remote == b.remote
        && a.baseline == b.baseline
        && a.environment == b.environment
        && a.inventory_lookup == b.inventory_lookup
        && a.initial_association_authorized == b.initial_association_authorized
        && a.prior_conflict == b.prior_conflict
        && a.association_candidates == b.association_candidates
        && a.inventory_revision.is_some() == b.inventory_revision.is_some()
        && active(a).eq(active(b))
        && a.observations.local_coverage == b.observations.local_coverage
        && a.observations.remote_coverage == b.observations.remote_coverage
}

fn active(file: &File) -> impl Iterator<Item = &crate::inventory::models::PendingOperation> {
    file.pending_operations.iter().filter(|op| {
        matches!(
            op.state,
            OperationState::Pending | OperationState::Running | OperationState::AppliedUnconfirmed
        )
    })
}

#[cfg(test)]
pub(in crate::orchestrator) mod tests {
    use super::*;
    /// The members of a round that observed `paths` and has a File for each of `items`.
    pub(in crate::orchestrator) fn members(
        paths: impl IntoIterator<Item = crate::models::Path>,
        items: impl IntoIterator<Item = SynchronizationItem>,
    ) -> Arc<Members> {
        let items: Vec<_> = items.into_iter().collect();
        Arc::new(Members {
            items: items
                .iter()
                .filter_map(|item| item.item_id.as_ref())
                .collect(),
            remotes: items
                .iter()
                .filter_map(|item| item.remote_id.as_ref())
                .collect(),
            paths: paths
                .into_iter()
                .chain(items.iter().filter_map(|item| item.local_path.clone()))
                .collect(),
        })
    }
    use crate::models::{Evidence, RemoteId};
    use crate::orchestrator::analyzer::tests::fixture;
    #[test]
    fn round_membership_survives_digesting_identities_and_paths() {
        let item = |id: &str, remote: &str, path: &str| SynchronizationItem {
            item_id: Some(ItemId(id.into())),
            remote_id: Some(RemoteId(remote.into())),
            local_path: Some(path.into()),
            display_name: None,
        };
        let candidates = members(
            [],
            [item("a", "ra", "dir/a.txt"), item("b", "rb", "dir/b.txt")],
        );
        assert!(contains(&candidates, &item("a", "other", "other")));
        let by_remote = SynchronizationItem {
            item_id: None,
            ..item("x", "rb", "other")
        };
        assert!(contains(&candidates, &by_remote));
        let by_path = SynchronizationItem {
            item_id: None,
            remote_id: None,
            ..item("x", "x", "dir/b.txt")
        };
        assert!(contains(&candidates, &by_path));
        assert!(!contains(&candidates, &item("c", "ra", "dir/a.txt")));
        let unknown_path = SynchronizationItem {
            item_id: None,
            remote_id: None,
            ..item("x", "x", "dir/c.txt")
        };
        assert!(!contains(&candidates, &unknown_path));
    }
    #[test]
    fn anonymous_conflict_retires_only_after_complete_unowned_absence() {
        let mut reconciliation = Reconciliation::default();
        let mut pending = SynchronizationPending {
            item: SynchronizationItem {
                item_id: None,
                remote_id: None,
                local_path: Some("old/path".into()),
                display_name: None,
            },
            issue: crate::SynchronizationIssue {
                kind: SynchronizationIssueKind::Conflict,
                retryable: false,
            },
            since: crate::models::Timestamp { unix_millis: 1 },
            missing: Vec::new(),
            interruption: None,
        };
        let round = |source,
                     paths: BTreeSet<crate::models::Path>,
                     items: BTreeSet<SynchronizationItem>| CompletedRound {
            source,
            epoch: Some(2),
            members: members(paths, items),
            view: None,
        };
        assert!(!reconciliation.obsolete(&pending, 2, 2));
        reconciliation.complete(round(Source::Local, BTreeSet::new(), BTreeSet::new()));
        assert!(!reconciliation.obsolete(&pending, 2, 2));
        reconciliation.complete(round(Source::Remote, BTreeSet::new(), BTreeSet::new()));
        assert!(
            !reconciliation.obsolete(&pending, 2, 2),
            "ordinary conflicts remain protected"
        );
        reconciliation.track_unbound_ambiguity(&pending.item);
        assert!(reconciliation.obsolete(&pending, 2, 2));
        assert!(
            !reconciliation.obsolete(&pending, 3, 3),
            "both rounds must cover the effect epoch"
        );
        reconciliation.complete(round(
            Source::Local,
            ["old/path".into()].into(),
            BTreeSet::new(),
        ));
        assert!(
            !reconciliation.obsolete(&pending, 2, 2),
            "an owned namespace slot cannot prove absence"
        );
        reconciliation.complete(round(
            Source::Local,
            BTreeSet::new(),
            [pending.item.clone()].into(),
        ));
        assert!(
            !reconciliation.obsolete(&pending, 2, 2),
            "a current candidate retains the conflict"
        );
        reconciliation.complete(round(Source::Local, BTreeSet::new(), BTreeSet::new()));
        pending.item.item_id = Some(ItemId("durable".into()));
        assert!(
            !reconciliation.obsolete(&pending, 2, 2),
            "identified conflicts are durable"
        );
        pending.item.item_id = None;
        pending.item.remote_id = Some(RemoteId("remote".into()));
        assert!(
            !reconciliation.obsolete(&pending, 2, 2),
            "remote identity cannot be discarded"
        );
    }

    #[test]
    fn a_remote_round_with_an_older_local_capture_does_not_keep_a_local_item() {
        let item = SynchronizationItem {
            item_id: None,
            remote_id: None,
            local_path: Some("gone".into()),
            display_name: None,
        };
        let mut pending = SynchronizationPending {
            item: item.clone(),
            issue: crate::SynchronizationIssue {
                kind: SynchronizationIssueKind::Unsupported(None),
                retryable: false,
            },
            since: crate::models::Timestamp { unix_millis: 1 },
            missing: Vec::new(),
            interruption: None,
        };
        let round = |source, items: BTreeSet<SynchronizationItem>| CompletedRound {
            source,
            epoch: Some(2),
            members: members([], items),
            view: None,
        };
        let mut reconciliation = Reconciliation::default();
        reconciliation.complete(round(Source::Remote, [item.clone()].into()));
        reconciliation.complete(round(Source::Local, [item].into()));
        assert!(
            !reconciliation.obsolete(&pending, 2, 2),
            "the local round still has the item"
        );
        reconciliation.complete(round(Source::Local, BTreeSet::new()));
        assert!(reconciliation.obsolete(&pending, 2, 2));

        pending.item.remote_id = Some(RemoteId("remote".into()));
        reconciliation.complete(round(Source::Remote, [pending.item.clone()].into()));
        assert!(
            !reconciliation.obsolete(&pending, 2, 2),
            "a remote round decides for an item of the provider"
        );
    }

    #[test]
    fn repeated_cancellations_on_unchanged_evidence_wait_before_a_new_plan() {
        let mut retries = Retries::default();
        let mut file = fixture();
        let item = SynchronizationItem {
            item_id: file.identity.item_id.clone(),
            remote_id: None,
            local_path: None,
            display_name: None,
        };
        let now = Instant::now();
        for _ in 0..IMMEDIATE_REPLANS {
            retries.invalidated(&item, &file, now);
            assert!(retries.ready(&item, &file, now));
            assert_eq!(retries.deadline(), None);
        }
        retries.invalidated(&item, &file, now);
        assert!(!retries.ready(&item, &file, now));
        let first = now + Duration::from_secs(5);
        assert_eq!(retries.deadline(), Some(first));
        assert!(retries.ready(&item, &file, first));
        retries.invalidated(&item, &file, first);
        assert!(!retries.ready(&item, &file, first + Duration::from_secs(9)));
        assert!(retries.ready(&item, &file, first + Duration::from_secs(10)));
        file.local.size = Evidence::Known(987_654);
        assert!(
            retries.ready(&item, &file, first),
            "changed evidence is planned at once"
        );
        retries.invalidated(&item, &file, first);
        assert!(retries.ready(&item, &file, first));
    }

    #[test]
    fn each_retry_deadline_requests_fresh_evidence_once() {
        let mut retries = Retries::default();
        assert_eq!(retries.deadline(), None);
        let item = |path: &str| SynchronizationItem {
            item_id: None,
            remote_id: None,
            local_path: Some(path.into()),
            display_name: None,
        };
        let file = fixture();
        let now = Instant::now();
        let after = |seconds| now + Duration::from_secs(seconds);
        retries.failed(&item("permanent"), &file, false, now);
        assert_eq!(retries.deadline(), None);
        retries.failed(&item("a"), &file, true, now);
        retries.failed(&item("b"), &file, true, after(1));
        assert_eq!(retries.deadline(), Some(after(5)));

        // The later deadline waits for the spacing instead of one delivery per item.
        retries.announce(after(5));
        assert_eq!(retries.deadline(), Some(after(10)));
        retries.announce(after(10));
        assert_eq!(retries.deadline(), None);

        // A new failure backs off further and asks again; success asks nothing.
        retries.failed(&item("a"), &file, true, after(11));
        assert_eq!(retries.deadline(), Some(after(21)));
        retries.resolved(&item("a"));
        assert_eq!(retries.deadline(), None);
    }
    #[test]
    fn transient_retries_back_off_and_changes_bypass_the_delay() {
        let mut retries = Retries::default();
        let now = Instant::now();
        let file = fixture();
        let item = SynchronizationItem {
            item_id: file.identity.item_id.clone(),
            remote_id: file.identity.remote_id.clone(),
            local_path: file.local.path.clone(),
            display_name: None,
        };
        retries.failed(&item, &file, true, now);
        assert!(!retries.ready(&item, &file, now + Duration::from_secs(4)));
        assert!(retries.ready(&item, &file, now + Duration::from_secs(5)));
        retries.failed(&item, &file, true, now + Duration::from_secs(5));
        assert!(!retries.ready(&item, &file, now + Duration::from_secs(14)));
        assert!(retries.ready(&item, &file, now + Duration::from_secs(15)));
        let mut changed = file.clone();
        changed.remote.version = crate::models::Evidence::Known(999);
        assert!(retries.ready(&item, &changed, now + Duration::from_secs(6)));
        retries.failed(&item, &changed, false, now);
        assert!(!retries.ready(&item, &changed, now + Duration::from_secs(3600)));
        retries.resolved(&item);
        assert!(retries.ready(&item, &changed, now));
    }
}

#[cfg(test)]
mod association_tests {
    use super::*;
    use crate::{
        detectors::AssociationCandidate, models::Evidence, orchestrator::analyzer::tests::fixture,
    };
    #[test]
    fn changed_counterpart_evidence_reopens_failed_association() {
        let mut file = fixture();
        let item = SynchronizationItem {
            item_id: None,
            remote_id: None,
            local_path: file.local.path.clone(),
            display_name: None,
        };
        file.association_candidates.push(AssociationCandidate {
            local: file.local.clone(),
            remote: file.remote.clone(),
            parents_correspond: Evidence::NotCollected,
            former: false,
        });
        let mut retries = Retries::default();
        let now = Instant::now();
        retries.failed(&item, &file, false, now);
        assert!(!retries.ready(&item, &file, now + Duration::from_secs(3600)));
        file.association_candidates[0].parents_correspond = Evidence::Known(true);
        assert!(retries.ready(&item, &file, now));
    }
}
