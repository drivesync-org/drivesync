//! What the user sees about one or all accounts: items found on Drive and items synchronized.
//!
//! Counts come from the first synchronization pass while it runs and from the last
//! convergence audit afterwards, so a restart without changes still shows a known total.
use super::{ActivityData, ActivityStatus, Count};
use drivesync_engine::{sync_view::*, AccountId, SynchronizationIssueKind};
use std::collections::BTreeMap;

/// Items already synchronized out of the items known for the root.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::ui::dashboard) struct Synchronized {
    pub(in crate::ui::dashboard) count: Option<(u64, u64)>,
    pub(in crate::ui::dashboard) partial: bool,
    pub(in crate::ui::dashboard) status: ActivityStatus,
    /// No count is known because items that need attention hold back its verification.
    pub(in crate::ui::dashboard) blocked: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::ui::dashboard) struct Overview {
    /// Items found on Drive.
    pub(in crate::ui::dashboard) remote: ActivityData,
    pub(in crate::ui::dashboard) synchronized: Synchronized,
    /// First-pass progress that never moves backwards while the pass runs.
    pub(in crate::ui::dashboard) initial: Option<InitialProgress>,
}

/// Keeps first-pass progress monotonic per account.
///
/// The Engine withdraws an item from the checked set when new work is planned for it, so
/// its raw count can fall back while operations run. Users read that as lost progress;
/// completion is still decided by the Engine alone.
#[derive(Default)]
pub(in crate::ui::dashboard) struct OverviewTracker {
    floors: BTreeMap<AccountId, (u64, InitialProgress)>,
}

fn root(view: &AccountView) -> Option<&RootView> {
    view.root
        .as_deref()
        .filter(|root| root.account == view.account)
}

/// Items known for the root once ignored items are discounted.
fn known(audit: &AuditHorizon) -> u64 {
    audit.inventory_items.saturating_sub(audit.ignored_items) as u64
}

impl OverviewTracker {
    fn initial(&mut self, view: &AccountView) -> Option<InitialProgress> {
        let Some((session, progress)) = root(view)
            .and_then(|root| root.initial.map(|progress| (root.session, progress)))
            .filter(|(_, progress)| progress.total > 0)
        else {
            self.floors.remove(&view.account);
            return None;
        };
        let floor = self
            .floors
            .entry(view.account.clone())
            .or_insert((session, progress));
        if floor.0 != session {
            *floor = (session, progress);
        }
        let assessed = floor.1.assessed.max(progress.assessed).min(progress.total);
        floor.1 = InitialProgress {
            assessed,
            ..progress
        };
        Some(floor.1)
    }

    fn account_overview(&mut self, view: &AccountView, mut remote: ActivityData) -> Overview {
        let initial = self.initial(view);
        let audit = root(view).and_then(|root| root.audit.as_ref());
        let synchronized = if let Some(progress) = initial {
            Synchronized {
                count: Some((progress.assessed, progress.total)),
                partial: false,
                status: ActivityStatus::Running,
                blocked: false,
            }
        } else if let Some(audit) = audit {
            let total = known(audit);
            Synchronized {
                count: Some(((audit.converged_items as u64).min(total), total)),
                partial: false,
                status: if audit.current && audit.complete {
                    ActivityStatus::Idle
                } else {
                    ActivityStatus::Unknown
                },
                blocked: false,
            }
        } else {
            Synchronized {
                // The Engine verifies the whole root only once no item is held back.
                // Routine waits are not retryable either, but ask nothing of the user.
                blocked: root(view).is_some_and(|root| {
                    root.pending.iter().any(|pending| {
                        !pending.issue.retryable
                            && !pending.skipped()
                            && !matches!(
                                pending.issue.kind,
                                SynchronizationIssueKind::Deferred
                                    | SynchronizationIssueKind::DeferredFor(_)
                                    | SynchronizationIssueKind::PreconditionFailed
                            )
                    })
                }),
                ..Synchronized::default()
            }
        };
        // A pass resumed after a restart may not list the items it already knows again.
        if let (None, Some(progress)) = (remote.count, initial) {
            remote.count = Some(Count {
                unit: Unit::ItemsCollected,
                value: progress.total,
            });
            remote.partial = false;
            if remote.status == ActivityStatus::Unknown && progress.listing_complete {
                remote.status = ActivityStatus::Idle;
            }
        }
        // The reading counts everything it goes through, also what is left out afterwards, such as
        // hidden folders. Once both sides are proven equal, their size is what was found.
        if let (None, Some(audit), Some(count)) = (initial, audit, &mut remote.count) {
            let total = known(audit);
            if audit.complete && audit.converged_items as u64 >= total {
                count.value = total;
            }
        }
        // Incremental observation after a restart lists nothing; fall back to known items.
        if remote.count.is_none() {
            if let Some(audit) = audit {
                remote.count = Some(Count {
                    unit: Unit::Items,
                    value: known(audit),
                });
                remote.partial = false;
                if remote.status == ActivityStatus::Unknown && audit.current {
                    remote.status = ActivityStatus::Idle;
                }
            }
        }
        // The listing seen last may be of only one of the selected folders.
        let least = initial
            .map(|progress| progress.total)
            .or_else(|| audit.map(known));
        if let (Some(count), Some(least)) = (&mut remote.count, least) {
            count.value = count.value.max(least);
        }
        Overview {
            remote,
            synchronized,
            initial,
        }
    }

    pub(in crate::ui::dashboard) fn account(
        &mut self,
        view: &AccountView,
        remote: ActivityData,
    ) -> Overview {
        self.floors.retain(|id, _| id == &view.account);
        self.account_overview(view, remote)
    }

    /// Sum every account; `remote` holds each account's own discovery activity.
    pub(in crate::ui::dashboard) fn global(
        &mut self,
        view: &EngineView,
        remote: &BTreeMap<AccountId, ActivityData>,
    ) -> Overview {
        self.floors.retain(|id, _| view.accounts.contains_key(id));
        let overviews: Vec<_> = view
            .accounts
            .iter()
            .filter(|(id, account)| *id == &account.account)
            .map(|(id, account)| {
                self.account_overview(account, remote.get(id).copied().unwrap_or_default())
            })
            .collect();
        merge(&overviews)
    }
}

fn merge_status(mut statuses: impl Iterator<Item = ActivityStatus> + Clone) -> ActivityStatus {
    if statuses.clone().any(|s| s == ActivityStatus::Running) {
        ActivityStatus::Running
    } else if statuses.clone().any(|s| s == ActivityStatus::Interrupted) {
        ActivityStatus::Interrupted
    } else if statuses.clone().next().is_some() && statuses.all(|s| s == ActivityStatus::Idle) {
        ActivityStatus::Idle
    } else {
        ActivityStatus::Unknown
    }
}

fn merge(overviews: &[Overview]) -> Overview {
    let mut remote = ActivityData {
        status: merge_status(overviews.iter().map(|o| o.remote.status)),
        ..ActivityData::default()
    };
    let mut remote_complete = !overviews.is_empty();
    for count in overviews.iter().map(|o| o.remote.count) {
        match (remote.count, count) {
            (None, Some(count)) => remote.count = Some(count),
            (Some(sum), Some(count)) => {
                // Mixed units still describe items; the wording follows the first one.
                remote.count = Some(Count {
                    value: sum.value.saturating_add(count.value),
                    ..sum
                });
            }
            _ => remote_complete = false,
        }
        remote_complete &= overviews.iter().all(|o| !o.remote.partial);
    }
    remote.partial = !remote_complete && remote.count.is_some();
    let mut synchronized = Synchronized {
        status: merge_status(overviews.iter().map(|o| o.synchronized.status)),
        ..Synchronized::default()
    };
    let mut complete = !overviews.is_empty();
    for count in overviews.iter().map(|o| o.synchronized.count) {
        match (synchronized.count, count) {
            (None, Some(count)) => synchronized.count = Some(count),
            (Some((done, total)), Some((more, of))) => {
                synchronized.count = Some((done.saturating_add(more), total.saturating_add(of)));
            }
            _ => complete = false,
        }
    }
    synchronized.partial = !complete && synchronized.count.is_some();
    synchronized.blocked = overviews.iter().any(|o| o.synchronized.blocked);
    let initial = overviews
        .iter()
        .filter_map(|o| o.initial)
        .reduce(|a, b| InitialProgress {
            assessed: a.assessed + b.assessed,
            total: a.total + b.total,
            listing_complete: a.listing_complete && b.listing_complete,
        });
    Overview {
        remote,
        synchronized,
        initial,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drivesync_engine::models::SyncRootId;
    use std::{sync::Arc, time::Instant};

    fn view(
        id: &str,
        session: u64,
        initial: Option<(u64, u64)>,
        audit: Option<(usize, usize)>,
    ) -> AccountView {
        let account = AccountId(id.into());
        let state = State {
            functional: Functional::NotEstablished,
            lifecycle: Lifecycle::Active,
            operational: Operational::Idle,
            convergence: Convergence::Unverified,
            available: true,
            attention: Attention::default(),
            paused: None,
            summary: Summary::Waiting,
        };
        let root = RootView {
            updated: Instant::now(),
            audit_in_progress: false,
            initial: initial.map(|(assessed, total)| InitialProgress {
                assessed,
                total,
                listing_complete: true,
            }),
            root: SyncRootId("root".into()),
            account: account.clone(),
            session,
            revision: 1,
            state: state.clone(),
            actions: vec![],
            featured: None,
            progress: Progress {
                coverage: Coverage::Partial,
                primary: None,
                quantities: vec![],
            },
            pending: vec![],
            source_waits: vec![],
            unattached_steps: vec![],
            recent: vec![],
            audit: audit.map(|(converged, inventory)| AuditHorizon {
                current: true,
                epoch: 1,
                capture_revision: 1,
                checked: Instant::now(),
                complete: true,
                coverage_complete: true,
                converged_items: converged,
                ignored_items: 0,
                preferences: Default::default(),
                inventory_items: inventory,
                unresolved_conflicts: 0,
                unconfirmed_operations: 0,
            }),
        };
        AccountView {
            account,
            revision: 1,
            state,
            root: Some(Arc::new(root)),
        }
    }

    #[test]
    fn first_pass_progress_never_moves_backwards_within_a_session() {
        let mut tracker = OverviewTracker::default();
        let remote = ActivityData::default();
        let seen = |tracker: &mut OverviewTracker, assessed, session| {
            tracker
                .account(&view("a", session, Some((assessed, 100)), None), remote)
                .initial
                .unwrap()
                .assessed
        };
        assert_eq!(seen(&mut tracker, 40, 1), 40);
        assert_eq!(seen(&mut tracker, 25, 1), 40);
        assert_eq!(seen(&mut tracker, 60, 1), 60);
        let overview = tracker.account(&view("a", 1, Some((10, 100)), None), remote);
        assert_eq!(overview.synchronized.count, Some((60, 100)));
        assert_eq!(overview.synchronized.status, ActivityStatus::Running);
        // The items found stay visible even when this session listed nothing itself.
        assert_eq!(
            overview.remote.count,
            Some(Count {
                unit: Unit::ItemsCollected,
                value: 100
            })
        );
        assert_eq!(overview.remote.status, ActivityStatus::Idle);
        // A new session or a finished pass starts from the Engine's value again.
        assert_eq!(seen(&mut tracker, 5, 2), 5);
        assert_eq!(
            tracker.account(&view("a", 2, None, None), remote).initial,
            None
        );
        assert_eq!(seen(&mut tracker, 3, 2), 3);
    }

    #[test]
    fn audit_supplies_known_totals_after_a_restart() {
        let mut tracker = OverviewTracker::default();
        let overview = tracker.account(
            &view("a", 1, None, Some((4560, 4567))),
            ActivityData::default(),
        );
        assert_eq!(overview.synchronized.count, Some((4560, 4567)));
        assert_eq!(overview.synchronized.status, ActivityStatus::Idle);
        assert_eq!(
            overview.remote.count,
            Some(Count {
                unit: Unit::Items,
                value: 4567
            })
        );
        assert_eq!(overview.remote.status, ActivityStatus::Idle);
        // A count observed in this session is kept as is.
        let listed = ActivityData {
            count: Some(Count {
                unit: Unit::ItemsCollected,
                value: 4570,
            }),
            partial: false,
            status: ActivityStatus::Running,
        };
        assert_eq!(
            tracker
                .account(&view("a", 1, None, Some((1, 2))), listed)
                .remote,
            listed
        );
        // With several folders, the last listing may be of a small one.
        for view in [
            view("a", 1, None, Some((5000, 5000))),
            view("a", 1, Some((10, 5000)), None),
        ] {
            let found = tracker.account(&view, listed).remote.count.unwrap();
            assert_eq!(found.value, 5000);
        }
        let empty = tracker.account(&view("a", 1, None, None), ActivityData::default());
        assert_eq!(empty.synchronized, Synchronized::default());
        assert_eq!(empty.remote.count, None);
    }

    #[test]
    fn items_found_leave_out_what_is_not_synchronized() {
        // Two of the 45 items that the reading went through are in a hidden folder.
        let read = |status| ActivityData {
            count: Some(Count {
                unit: Unit::ItemsCollected,
                value: 45,
            }),
            partial: false,
            status,
        };
        let found = |view, status| {
            OverviewTracker::default()
                .account(&view, read(status))
                .remote
        };
        for status in [ActivityStatus::Idle, ActivityStatus::Running] {
            let remote = found(view("a", 1, None, Some((43, 43))), status);
            assert_eq!(
                remote.count,
                Some(Count {
                    unit: Unit::ItemsCollected,
                    value: 43
                })
            );
            assert_eq!(remote.status, status);
        }
        // Until both sides are proven equal, what was read is all that is known.
        let status = ActivityStatus::Idle;
        assert_eq!(
            found(view("a", 1, None, Some((40, 43))), status),
            read(status)
        );
        assert_eq!(
            found(view("a", 1, Some((40, 45)), Some((43, 43))), status),
            read(status)
        );
        assert_eq!(found(view("a", 1, None, None), status), read(status));
    }

    #[test]
    fn items_that_need_attention_explain_a_missing_verification() {
        use drivesync_engine::{
            models::DateTime, SynchronizationIssue, SynchronizationItem, SynchronizationPending,
        };
        let blocked = |kind, retryable| {
            let mut view = view("a", 1, None, None);
            Arc::make_mut(view.root.as_mut().unwrap())
                .pending
                .push(SynchronizationPending {
                    item: SynchronizationItem {
                        item_id: None,
                        remote_id: None,
                        local_path: None,
                        display_name: None,
                    },
                    issue: SynchronizationIssue { kind, retryable },
                    since: DateTime { unix_millis: 0 },
                    missing: vec![],
                    interruption: None,
                });
            OverviewTracker::default()
                .account(&view, ActivityData::default())
                .synchronized
                .blocked
        };
        use drivesync_engine::SynchronizationProjectionIssue::{
            InvalidLocalName, SpecialLocalFile,
        };
        use SynchronizationIssueKind::{Deferred, Unsupported};
        assert!(blocked(Unsupported(Some(InvalidLocalName)), false));
        assert!(!blocked(Unsupported(Some(SpecialLocalFile)), false));
        assert!(blocked(Unsupported(None), false));
        assert!(!blocked(Unsupported(None), true));
        assert!(!blocked(Deferred, false));
    }

    #[test]
    fn global_sums_accounts_and_marks_missing_ones_as_partial() {
        let mut tracker = OverviewTracker::default();
        let accounts = [
            view("a", 1, Some((10, 100)), None),
            view("b", 1, None, Some((50, 50))),
            view("c", 1, None, None),
        ];
        let engine = EngineView {
            revision: 1,
            state: accounts[0].state.clone(),
            accounts: accounts
                .iter()
                .cloned()
                .map(|v| (v.account.clone(), Arc::new(v)))
                .collect(),
            active_accounts: 0,
            working_accounts: 0,
            waiting_accounts: 0,
            attention_accounts: 0,
            actions: vec![],
            featured: None,
            progress: Coverage::Unavailable,
        };
        let overview = tracker.global(&engine, &BTreeMap::new());
        assert_eq!(overview.synchronized.count, Some((60, 150)));
        assert!(overview.synchronized.partial);
        assert_eq!(overview.synchronized.status, ActivityStatus::Running);
        // The account in its first pass contributes the items found so far.
        assert_eq!(overview.remote.count.unwrap().value, 150);
        assert!(overview.remote.partial);
        assert_eq!(overview.initial.unwrap().total, 100);
    }
}
