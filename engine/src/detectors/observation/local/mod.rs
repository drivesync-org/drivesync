//! Continuous local observation by verified event-driven reads and periodic audits.
use super::{
    remote::interfaces::CancellationToken,
    scanner::{ScanError, ScanIssueKind, Scanner},
    LocalObservation, ObservationCoverage,
};
use crate::{
    detectors::activity::{ActivityGuard, Reason},
    models::*,
};
use activity::{Batch, Step};
pub(super) mod activity;
use std::{collections::BTreeMap, sync::Arc};
/// Retains only the last complete snapshot. Partial rounds cannot produce removal evidence.
pub(crate) struct LocalObserver {
    scanner: Scanner,
    previous: Option<BTreeMap<Path, Arc<LocalObservation>>>,
    recheck: bool,
    retrying: bool,
    latest: Vec<Arc<LocalObservation>>,
}
impl LocalObserver {
    pub(crate) fn new(scanner: Scanner) -> Self {
        Self {
            scanner,
            previous: None,
            recheck: false,
            retrying: false,
            latest: Vec::new(),
        }
    }
    pub(crate) fn event_fd(&self) -> Option<std::fs::File> {
        self.scanner.event_fd()
    }

    /// Completed traversal counters outlive the short-lived traversal child activity.
    pub(crate) fn progress(&self) -> crate::detectors::activity::Details {
        activity::counts(self.scanner.traversal())
    }

    /// Whether the last incomplete round is only awaiting a re-read: the tree changed while it
    /// was read, or the item budget was expanded. Inaccessible entries are never retryable.
    pub(crate) fn retrying(&self) -> bool {
        self.retrying
    }

    /// Full latest read, including unchanged entries; coverage is supplied by poll.
    ///
    /// The list is handed over and its entries are shared with the base of the next round, so
    /// a Context that retains the read adds no copy of them. Until the next poll a further
    /// call returns nothing.
    pub(crate) fn snapshot(&mut self, activity: &ActivityGuard) -> Vec<Arc<LocalObservation>> {
        let mut batch = Batch::new(Some(activity), Step::Materialize, self.latest.len());
        self.latest.iter().for_each(|_| batch.advance());
        batch.finish();
        std::mem::take(&mut self.latest)
    }
    /// Reads the tree and keeps a complete read as the base of the next one.
    pub(crate) fn poll(
        &mut self,
        cancel: &CancellationToken,
        activity: Option<&ActivityGuard>,
    ) -> Result<ObservationCoverage, ScanError> {
        self.scanner.set_progress(activity.map(activity::scanner));
        let prior = self.previous.as_ref().filter(|_| !self.recheck);
        let scan = self.scanner.poll(prior, cancel);
        self.scanner.set_progress(None);
        let mut scan = match scan {
            Ok(scan) => scan,
            Err(error) => {
                self.recheck = true;
                return Err(error);
            }
        };
        let budget_reached = scan
            .issues
            .iter()
            .any(|issue| issue.kind == ScanIssueKind::LimitReached);
        let expanded = budget_reached && self.scanner.expand_limit();
        let coverage = scan.coverage;
        self.retrying = coverage != ObservationCoverage::Complete
            && scan.issues.iter().all(|issue| match issue.kind {
                ScanIssueKind::Unstable => true,
                ScanIssueKind::LimitReached => expanded,
                ScanIssueKind::Unreadable => false,
            });
        // The Context holds the entries of the last delivered read. An entry read again with
        // the same evidence keeps that allocation, so both still share it after a full scan.
        if let Some(previous) = &self.previous {
            let mut batch = Batch::new(activity, Step::Compare, scan.entries.len());
            for (path, entry) in &mut scan.entries {
                if let Some(held) = previous.get(path).filter(|held| held.same_evidence(entry)) {
                    *entry = held.clone();
                }
                batch.advance();
            }
            batch.finish();
        }
        let step = if coverage == ObservationCoverage::Complete {
            Step::Materialize
        } else if budget_reached {
            Step::Recover(Reason::BudgetReached)
        } else {
            Step::Recover(Reason::IncompleteObservation)
        };
        let mut batch = Batch::new(activity, step, scan.entries.len());
        self.latest = scan
            .entries
            .values()
            .cloned()
            .inspect(|_| batch.advance())
            .collect();
        batch.finish();
        self.recheck = coverage != ObservationCoverage::Complete;
        if !self.recheck {
            self.previous = Some(scan.entries);
        }
        Ok(coverage)
    }
}
#[cfg(test)]
mod tests;
