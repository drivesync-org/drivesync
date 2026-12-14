//! Single owner of desktop notifications: preference gating, privacy and identifiers.
//!
//! Callers report events; this service decides whether and how they reach the
//! notification server. Withdrawal is never gated, so stale notices are always removed.
use crate::services::preferences::{NotificationPreferences, Preferences};
use adw::{gtk::gio, prelude::*};
use drivesync_engine::AccountId;
use gettextrs::gettext;

/// Replaceable notification slot; one event replaces the previous notice of its topic.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Topic<'a> {
    Background,
    Materialization,
    Deletions(&'a AccountId),
}

impl Topic<'_> {
    fn id(self) -> String {
        match self {
            Self::Background => "background".into(),
            Self::Materialization => "materialization".into(),
            Self::Deletions(account) => format!("deletions-{}", account.0),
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
}

/// Presentation decided from the event and the current preferences.
#[derive(Debug, PartialEq, Eq)]
struct Content {
    title: String,
    body: Option<String>,
    default_action: Option<&'static str>,
    buttons: Vec<(String, &'static str)>,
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
                    default_action: Some("app.show"),
                    buttons: vec![
                        ("Open DriveSync".into(), "app.show"),
                        ("Quit".into(), "app.quit"),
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
                    default_action: Some("app.show"),
                    buttons: vec![(gettext("Review"), "app.show")],
                });
            }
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

/// Posts the event when the stored preferences allow it, replacing its topic's
/// previous notice. Returns whether a notification was sent.
pub(crate) fn send(app: &impl IsA<gio::Application>, event: Event) -> bool {
    let Some(content) = event.content(&Preferences::load().notifications) else {
        return false;
    };
    let notice = gio::Notification::new(&content.title);
    notice.set_body(content.body.as_deref());
    if let Some(action) = content.default_action {
        notice.set_default_action(action);
    }
    for (label, action) in &content.buttons {
        notice.add_button(label, action);
    }
    app.send_notification(Some(&event.topic().id()), &notice);
    true
}

pub(crate) fn withdraw(app: &impl IsA<gio::Application>, topic: Topic) {
    app.withdraw_notification(&topic.id());
}

#[cfg(test)]
mod tests;
