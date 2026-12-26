//! Notices that the user put aside.
//!
//! Putting a notice aside settles nothing: the item keeps its blocker, so the account is never
//! presented as synchronized because of it, and DriveSync still acts as soon as it can. Only the
//! call for attention ends. It returns with another problem of the item, when the same one comes
//! back after being solved, and with the next session.
use super::*;

#[derive(Default)]
pub(super) struct Dismissed(Vec<(SynchronizationItem, SynchronizationIssueKind)>);

/// Problems with a question of their own: putting them aside would hide the only answer.
fn asks(kind: SynchronizationIssueKind) -> bool {
    matches!(
        kind,
        SynchronizationIssueKind::Conflict | SynchronizationIssueKind::DeletionConfirmation
    )
}

impl Dismissed {
    pub(super) fn contains(
        &self,
        item: &SynchronizationItem,
        issue: &SynchronizationIssue,
    ) -> bool {
        self.0
            .iter()
            .any(|(known, kind)| *kind == issue.kind && same_item(known, item))
    }

    pub(super) fn forget(&mut self, item: &SynchronizationItem) {
        self.0.retain(|(known, _)| !same_item(known, item));
    }

    /// Another problem of the item is news. A wait is not: a new attempt goes through them.
    pub(super) fn blocked(&mut self, item: &SynchronizationItem, issue: &SynchronizationIssue) {
        if !pending::transient(issue.kind) {
            self.0
                .retain(|(known, kind)| *kind == issue.kind || !same_item(known, item));
        }
    }
}

impl Orchestrator {
    /// Whether anything was put aside; `false` when the item has no such problem now.
    pub(super) fn dismiss(&mut self, item: &SynchronizationItem) -> bool {
        let found: Vec<_> = self
            .blockers
            .matching(item)
            .filter(|(item, issue)| {
                !pending::transient(issue.kind)
                    && !asks(issue.kind)
                    && !self.dismissed.contains(item, issue)
            })
            .map(|(item, issue)| (item.clone(), issue.kind))
            .collect();
        if found.is_empty() {
            return false;
        }
        self.dismissed.0.extend(found);
        self.settle();
        true
    }
}
