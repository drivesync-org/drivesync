//! Single owner of desktop notifications: preference gating, privacy and identifiers.
//!
//! Callers report events; this service decides whether and how they reach the
//! notification server. Withdrawal is never gated, so stale notices are always removed.
use crate::services::preferences::{NotificationPreferences, Preferences};
use adw::{gtk::gio, prelude::*};
use drivesync_engine::AccountId;
use gettextrs::{gettext, ngettext};

/// Replaceable notification slot; one event replaces the previous notice of its topic.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Topic<'a> {
    Background,
    Materialization,
    Deletions(&'a AccountId),
    SyncErrors(&'a AccountId),
    SyncConflicts(&'a AccountId),
    /// Items that went to another selected folder; each move has a notice of its own.
    FolderMove(&'a AccountId, u64),
}

impl Topic<'_> {
    fn id(self) -> String {
        match self {
            Self::Background => "background".into(),
            Self::Materialization => "materialization".into(),
            Self::Deletions(account) => format!("deletions-{}", account.0),
            Self::SyncErrors(account) => format!("sync-errors-{}", account.0),
            Self::SyncConflicts(account) => format!("sync-conflicts-{}", account.0),
            Self::FolderMove(account, id) => format!("folder-move-{}-{id}", account.0),
        }
    }
}

/// Error text and whether it can name local files or folders.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Detail<'a> {
    pub message: &'a str,
    pub names_items: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Event<'a> {
    /// The window was hidden while DriveSync keeps running.
    Background,
    DownloadStarted,
    DownloadCompleted,
    DownloadFailed(Detail<'a>),
    /// Launching the file failed; this is not a synchronization failure.
    OpenFailed(Detail<'a>),
    DeletionsPending {
        account: &'a AccountId,
        identity: &'a str,
    },
    /// An answer no longer matched the pending deletions.
    DeletionsChanged(&'a AccountId),
    /// Current failure count of one account; one notice per account.
    SyncErrors(Problems<'a>),
    /// Current conflict count of one account; one notice per account.
    SyncConflicts(Problems<'a>),
    /// Items went from one selected folder of an account to another.
    FolderMove(&'a AccountId, &'a drivesync_engine::FolderMove),
}

/// Account-grouped synchronization problems.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Problems<'a> {
    pub account: &'a AccountId,
    pub identity: &'a str,
    pub count: usize,
}

/// Application action with an optional string target.
#[derive(Debug, PartialEq, Eq)]
struct Action {
    name: &'static str,
    target: Option<String>,
}

impl Action {
    fn plain(name: &'static str) -> Self {
        Self { name, target: None }
    }
}

/// Presentation decided from the event and the current preferences.
#[derive(Debug, PartialEq, Eq)]
struct Content {
    title: String,
    body: Option<String>,
    default_action: Option<Action>,
    buttons: Vec<(String, Action)>,
}

impl<'a> Event<'a> {
    fn topic(self) -> Topic<'a> {
        match self {
            Self::Background => Topic::Background,
            Self::DownloadStarted
            | Self::DownloadCompleted
            | Self::DownloadFailed(_)
            | Self::OpenFailed(_) => Topic::Materialization,
            Self::DeletionsPending { account, .. } | Self::DeletionsChanged(account) => {
                Topic::Deletions(account)
            }
            Self::SyncErrors(problems) => Topic::SyncErrors(problems.account),
            Self::SyncConflicts(problems) => Topic::SyncConflicts(problems.account),
            Self::FolderMove(account, moved) => Topic::FolderMove(account, moved.id),
        }
    }

    fn allowed(self, preferences: &NotificationPreferences) -> bool {
        preferences.enabled
            && match self {
                Self::Background => preferences.background,
                Self::DownloadStarted => preferences.download_started,
                Self::DownloadCompleted => preferences.download_completed,
                Self::DownloadFailed(_) => preferences.download_failed,
                Self::OpenFailed(_) => preferences.open_failed,
                Self::DeletionsPending { .. } | Self::DeletionsChanged(_) => {
                    preferences.deletion_confirmation
                }
                Self::SyncErrors(_) => preferences.sync_errors,
                Self::SyncConflicts(_) => preferences.sync_conflicts,
                Self::FolderMove(..) => true,
            }
    }

    fn content(self, preferences: &NotificationPreferences) -> Option<Content> {
        if !self.allowed(preferences) {
            return None;
        }
        let detail = |detail: Detail| {
            (preferences.show_file_names || !detail.names_items).then(|| detail.message.to_owned())
        };
        let (title, body) = match self {
            Self::Background => {
                return Some(Content {
                    title: "DriveSync continues running".into(),
                    body: Some("DriveSync is running in the background.".into()),
                    default_action: Some(Action::plain("app.show")),
                    buttons: vec![
                        ("Open DriveSync".into(), Action::plain("app.show")),
                        ("Quit".into(), Action::plain("app.quit")),
                    ],
                });
            }
            Self::DownloadStarted => (
                gettext("Downloading file"),
                Some(gettext("The file will open when the download finishes.")),
            ),
            Self::DownloadCompleted => (
                gettext("File downloaded"),
                Some(gettext("The file is available on this computer.")),
            ),
            Self::DownloadFailed(value) => {
                (gettext("The file could not be downloaded"), detail(value))
            }
            Self::OpenFailed(value) => (gettext("The file could not be opened"), detail(value)),
            Self::DeletionsPending { identity, .. } => {
                let review = gettext("Review the files before they are moved to the trash.");
                return Some(Content {
                    title: gettext("Confirm deletions"),
                    body: Some(if preferences.show_account_identity {
                        format!("{identity} · {review}")
                    } else {
                        review
                    }),
                    default_action: Some(Action::plain("app.show")),
                    buttons: vec![(gettext("Review"), Action::plain("app.show"))],
                });
            }
            Self::SyncErrors(problems) => {
                return Some(problems.content(
                    preferences,
                    gettext("Synchronization errors"),
                    ngettext(
                        "{count} error prevents files from synchronizing.",
                        "{count} errors prevent files from synchronizing.",
                        problems.count as u32,
                    ),
                ));
            }
            Self::SyncConflicts(problems) => {
                return Some(problems.content(
                    preferences,
                    gettext("Synchronization conflicts"),
                    ngettext(
                        "{count} conflict needs your decision.",
                        "{count} conflicts need your decision.",
                        problems.count as u32,
                    ),
                ));
            }
            Self::FolderMove(_, moved) => folder_move(moved, preferences.show_file_names),
            Self::DeletionsChanged(_) => (
                gettext("The deletion list changed"),
                Some(gettext(
                    "No new permission was granted. Review the current files again.",
                )),
            ),
        };
        Some(Content {
            title,
            body,
            default_action: None,
            buttons: Vec::new(),
        })
    }
}

/// Tells a move between selected folders, which the service sees as a new item and a deletion.
fn folder_move(moved: &drivesync_engine::FolderMove, names: bool) -> (String, Option<String>) {
    use drivesync_engine::FolderMoveKind;
    let one = moved.items == 1;
    let (title, body) = match (moved.kind, one) {
        (FolderMoveKind::Moved, true) => (
            gettext("Item moved to another folder"),
            gettext("“{name}” went from “{from}” to “{to}”. In the cloud, it was added to the new folder and the old copy went to the trash."),
        ),
        (FolderMoveKind::Moved, false) => (
            gettext("Items moved to another folder"),
            gettext("{count} items went from “{from}” to “{to}”. In the cloud, they were added to the new folder and the old copies went to the trash."),
        ),
        (FolderMoveKind::Returned, true) => (
            gettext("Item returned to its folder"),
            gettext("“{name}” went back to “{from}” because it is not downloaded. Download it before moving it to “{to}”. Nothing changed in the cloud."),
        ),
        (FolderMoveKind::Returned, false) => (
            gettext("Items returned to their folder"),
            gettext("{count} items went back to “{from}” because they are not downloaded. Download them before moving them to “{to}”. Nothing changed in the cloud."),
        ),
    };
    let body = match (names, moved.kind) {
        (true, _) => Some(
            body.replace("{count}", &moved.items.to_string())
                .replace("{from}", &moved.from)
                .replace("{to}", &moved.to)
                .replace("{name}", &moved.name),
        ),
        (false, FolderMoveKind::Moved) => None,
        (false, FolderMoveKind::Returned) => Some(gettext(
            "Items that are not downloaded cannot go to another folder of the account. Download them first. Nothing changed in the cloud.",
        )),
    };
    (title, body)
}

impl Problems<'_> {
    /// Opens the account's problems page, which also lists its conflicts.
    fn content(
        self,
        preferences: &NotificationPreferences,
        title: String,
        summary: String,
    ) -> Content {
        let summary = summary.replace("{count}", &self.count.to_string());
        let review = || Action {
            name: "app.show-problems",
            target: Some(self.account.0.clone()),
        };
        Content {
            title,
            body: Some(if preferences.show_account_identity {
                format!("{} · {summary}", self.identity)
            } else {
                summary
            }),
            default_action: Some(review()),
            buttons: vec![(gettext("Review"), review())],
        }
    }
}

/// Whether a surface that `presents` something replaces its notifications.
pub(crate) fn replaced(presents: bool) -> bool {
    presents && Preferences::load().notifications.skip_presented
}

/// Posts the event when the stored preferences allow it, replacing its topic's
/// previous notice. Returns whether a notification was sent.
pub(crate) fn send(app: &impl IsA<gio::Application>, event: Event) -> bool {
    let Some(content) = event.content(&Preferences::load().notifications) else {
        return false;
    };
    let notice = gio::Notification::new(&content.title);
    notice.set_body(content.body.as_deref());
    if let Some(action) = &content.default_action {
        let target = action.target.as_ref().map(ToVariant::to_variant);
        notice.set_default_action_and_target_value(action.name, target.as_ref());
    }
    for (label, action) in &content.buttons {
        let target = action.target.as_ref().map(ToVariant::to_variant);
        notice.add_button_with_target_value(label, action.name, target.as_ref());
    }
    app.send_notification(Some(&event.topic().id()), &notice);
    true
}

pub(crate) fn withdraw(app: &impl IsA<gio::Application>, topic: Topic) {
    app.withdraw_notification(&topic.id());
}

#[cfg(test)]
mod tests;
