//! Account-grouped notifications for synchronization errors and conflicts.
//!
//! Counts come from the Engine view. A count is announced only after it has
//! persisted for [`GRACE`], so failures the Engine retries on its own stay quiet,
//! and an unchanged or decreasing count is never announced again.
use crate::services::notifications::{self, Event, Problems, Topic};
use adw::{
    gtk::{gio, glib},
    prelude::*,
};
use drivesync_engine::{AccountId, FolderMove, ListAccountsRequest};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

const GRACE: Duration = Duration::from_secs(60);
const INTERVAL: u32 = 5;
/// How long a requested page waits for the dashboard of a starting window.
const DASHBOARD_WAIT: Duration = Duration::from_secs(15);

pub(super) fn install(app: &adw::Application) {
    // Both present the window before opening a page of the account.
    for (name, page) in [("show-account", "open"), ("show-problems", "problems")] {
        let action = gio::SimpleAction::new(name, Some(&String::static_variant_type()));
        let weak_app = app.downgrade();
        action.connect_activate(move |_, parameter| {
            let (Some(app), Some(account)) = (
                weak_app.upgrade(),
                parameter.and_then(|value| value.get::<String>()),
            ) else {
                return;
            };
            app.activate_action("show", None);
            glib::spawn_future_local(open_page(app.downgrade(), account, page));
        });
        app.add_action(&action);
    }
}

/// Opens a page of `account` once the dashboard registered its navigation, which a window
/// that was just started does after restoring the accounts.
async fn open_page(app: glib::WeakRef<adw::Application>, account: String, page: &'static str) {
    let deadline = Instant::now() + DASHBOARD_WAIT;
    while let Some(app) = app.upgrade() {
        if app.has_action("files-root") {
            app.activate_action("files-root", Some(&(account, page).to_variant()));
            return;
        }
        if Instant::now() >= deadline {
            return;
        }
        drop(app);
        glib::timeout_future(Duration::from_millis(100)).await;
    }
}

/// Announces persistent errors and conflicts of every account until `app` is gone.
pub(crate) async fn monitor(app: gio::Application, engine: crate::client::EngineClient) {
    let app = app.downgrade();
    let mut trackers = BTreeMap::<(AccountId, Kind), Tracker>::new();
    let mut moves = BTreeMap::<AccountId, MoveTracker>::new();
    loop {
        glib::timeout_future_seconds(INTERVAL).await;
        let Some(app) = app.upgrade() else { break };
        let view = engine.synchronization_view();
        let now = Instant::now();
        for account in view.accounts.keys() {
            let folders = engine.selected_folders(account.clone()).await;
            let Some(folders) = folders else { continue };
            for told in moves.entry(account.clone()).or_default().due(folders.moves) {
                notifications::send(&app, Event::FolderMove(account, &told));
            }
        }
        moves.retain(|account, _| view.accounts.contains_key(account));
        let mut due = Vec::new();
        for (account, state) in &view.accounts {
            let attention = &state.state.attention;
            for (kind, count) in [
                (Kind::Errors, attention.failures),
                (Kind::Conflicts, attention.conflicts),
            ] {
                let tracker = trackers.entry((account.clone(), kind)).or_default();
                match tracker.observe(count, now) {
                    Decision::Notify => due.push((account.clone(), kind, count)),
                    Decision::Withdraw => notifications::withdraw(&app, kind.topic(account)),
                    Decision::Keep => {}
                }
            }
        }
        trackers.retain(|(account, kind), _| {
            let present = view.accounts.contains_key(account);
            if !present {
                notifications::withdraw(&app, kind.topic(account));
            }
            present
        });
        if due.is_empty() {
            continue;
        }
        let accounts = engine
            .list_accounts(ListAccountsRequest { provider: None })
            .await
            .map(|list| list.accounts)
            .unwrap_or_default();
        for (account, kind, count) in due {
            let identity = accounts
                .iter()
                .find(|candidate| candidate.id == account)
                .and_then(|candidate| {
                    candidate
                        .email
                        .as_deref()
                        .or(candidate.display_name.as_deref())
                })
                .unwrap_or("DriveSync");
            let problems = Problems {
                account: &account,
                identity,
                count,
            };
            let event = match kind {
                Kind::Errors => Event::SyncErrors(problems),
                Kind::Conflicts => Event::SyncConflicts(problems),
            };
            // Unsent counts stay due, so enabling the option applies at once.
            if notifications::send(&app, event) {
                if let Some(tracker) = trackers.get_mut(&(account.clone(), kind)) {
                    tracker.announced(count);
                }
            }
        }
    }
}

/// Moves between the selected folders of one account. One is told once it stopped growing, so a
/// folder with many files is announced as a whole.
#[derive(Default)]
struct MoveTracker {
    /// Items of each known move, and whether that count was already told.
    known: BTreeMap<u64, (usize, bool)>,
}

impl MoveTracker {
    fn due(&mut self, moves: Vec<FolderMove>) -> Vec<FolderMove> {
        self.known.retain(|id, _| moves.iter().any(|m| m.id == *id));
        moves
            .into_iter()
            .filter(|moved| match self.known.get_mut(&moved.id) {
                Some((items, told)) if *items == moved.items => !std::mem::replace(told, true),
                _ => {
                    self.known.insert(moved.id, (moved.items, false));
                    false
                }
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Errors,
    Conflicts,
}

impl Kind {
    fn topic(self, account: &AccountId) -> Topic<'_> {
        match self {
            Self::Errors => Topic::SyncErrors(account),
            Self::Conflicts => Topic::SyncConflicts(account),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Decision {
    Notify,
    Withdraw,
    Keep,
}

/// Deduplication state of one account and problem kind.
#[derive(Debug, Default)]
struct Tracker {
    /// Count of the visible notice; zero when none is shown.
    announced: usize,
    /// When the count first exceeded the announced one.
    rising_since: Option<Instant>,
}

impl Tracker {
    fn observe(&mut self, count: usize, now: Instant) -> Decision {
        if count == 0 {
            self.rising_since = None;
            return if std::mem::take(&mut self.announced) > 0 {
                Decision::Withdraw
            } else {
                Decision::Keep
            };
        }
        if count <= self.announced {
            // Resolved problems lower the baseline without a new notice.
            self.announced = count;
            self.rising_since = None;
            return Decision::Keep;
        }
        let since = *self.rising_since.get_or_insert(now);
        if now.duration_since(since) >= GRACE {
            Decision::Notify
        } else {
            Decision::Keep
        }
    }

    fn announced(&mut self, count: usize) {
        self.announced = count;
        self.rising_since = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_move_is_told_once_when_it_stops_growing_and_again_if_it_grows() {
        let moved = |items| FolderMove {
            id: 1,
            kind: drivesync_engine::FolderMoveKind::Moved,
            name: "Trip".into(),
            items,
            from: "Photos".into(),
            to: "Projects".into(),
        };
        let mut tracker = MoveTracker::default();
        assert!(tracker.due(vec![moved(1)]).is_empty());
        assert!(tracker.due(vec![moved(5)]).is_empty());
        assert_eq!(tracker.due(vec![moved(5)]), [moved(5)]);
        assert!(tracker.due(vec![moved(5)]).is_empty());
        assert!(tracker.due(vec![moved(6)]).is_empty());
        assert_eq!(tracker.due(vec![moved(6)]), [moved(6)]);
        assert!(tracker.due(Vec::new()).is_empty());
    }

    #[test]
    fn announces_persistent_counts_once() {
        let start = Instant::now();
        let mut tracker = Tracker::default();
        assert_eq!(tracker.observe(2, start), Decision::Keep);
        assert_eq!(tracker.observe(2, start + GRACE), Decision::Notify);
        tracker.announced(2);
        assert_eq!(tracker.observe(2, start + GRACE * 2), Decision::Keep);
        assert_eq!(tracker.observe(1, start + GRACE * 3), Decision::Keep);
        assert_eq!(tracker.observe(3, start + GRACE * 4), Decision::Keep);
        assert_eq!(tracker.observe(3, start + GRACE * 5), Decision::Notify);
    }

    #[test]
    fn transient_counts_stay_quiet_and_resolution_withdraws() {
        let start = Instant::now();
        let mut tracker = Tracker::default();
        assert_eq!(tracker.observe(1, start), Decision::Keep);
        assert_eq!(tracker.observe(0, start + GRACE / 2), Decision::Keep);
        assert_eq!(tracker.observe(1, start + GRACE), Decision::Keep);
        assert_eq!(tracker.observe(1, start + GRACE * 2), Decision::Notify);
        tracker.announced(1);
        assert_eq!(tracker.observe(0, start + GRACE * 3), Decision::Withdraw);
        assert_eq!(tracker.observe(0, start + GRACE * 4), Decision::Keep);
    }

    #[test]
    fn unsent_counts_remain_due() {
        let start = Instant::now();
        let mut tracker = Tracker::default();
        tracker.observe(1, start);
        assert_eq!(tracker.observe(1, start + GRACE), Decision::Notify);
        assert_eq!(tracker.observe(1, start + GRACE * 2), Decision::Notify);
    }
}
