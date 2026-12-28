//! Synchronization status presentation shared by Home cards and desktop integration.
//!
//! This is the single owner of card titles, descriptions, icons and visual tone.
//! Titles and descriptions are returned translated; icons are themed icon names.
//! GTK widgets and the public D-Bus projection render these values unchanged, so
//! external consumers never reinterpret health or pause states.
use crate::services::sync_health::SyncHealth;
use drivesync_engine::PauseReason;
use gettextrs::gettext;

/// Visual emphasis of a status, independent of the toolkit that renders it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    Neutral,
    Success,
    Warning,
}

impl Tone {
    /// Stable public key used by desktop consumers.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Neutral => "neutral",
            Self::Success => "success",
            Self::Warning => "warning",
        }
    }

    /// Matching libadwaita style class, if the tone has one.
    pub(crate) fn style_class(self) -> Option<&'static str> {
        match self {
            Self::Neutral => None,
            Self::Success => Some("success"),
            Self::Warning => Some("warning"),
        }
    }
}

/// Fully formatted status shown by a synchronization card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StatusPresentation {
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) icon: &'static str,
    pub(crate) tone: Tone,
    /// The status reports a problem the user can inspect from the application.
    pub(crate) actionable: bool,
}

impl StatusPresentation {
    fn new(
        title: &str,
        description: &str,
        icon: &'static str,
        tone: Tone,
        actionable: bool,
    ) -> Self {
        Self {
            title: gettext(title),
            description: gettext(description),
            icon,
            tone,
            actionable,
        }
    }
}

/// Status of one account card.
pub(crate) fn health(health: SyncHealth) -> StatusPresentation {
    match health {
        SyncHealth::Healthy => StatusPresentation::new(
            "Synchronized",
            "Synchronization is working normally.",
            "object-select-symbolic",
            Tone::Success,
            false,
        ),
        SyncHealth::Checking => StatusPresentation::new(
            "Verifying synchronization",
            "Checking whether your files are up to date.",
            "view-refresh-symbolic",
            Tone::Neutral,
            false,
        ),
        SyncHealth::Stalled => StatusPresentation::new(
            "Verification did not finish",
            "DriveSync could not confirm whether your files are up to date.",
            "dialog-warning-symbolic",
            Tone::Warning,
            true,
        ),
        SyncHealth::Pending => StatusPresentation::new(
            "Synchronization pending",
            "There are issues that need to be resolved.",
            "dialog-warning-symbolic",
            Tone::Warning,
            true,
        ),
        SyncHealth::NeedsAttention => StatusPresentation::new(
            "Attention required",
            "Synchronization could not be confirmed.",
            "dialog-warning-symbolic",
            Tone::Warning,
            true,
        ),
    }
}

/// Short state of one selected folder of an account.
pub(crate) fn folder(state: &drivesync_engine::sync_view::State) -> (String, Tone) {
    use drivesync_engine::sync_view::Summary;
    if !state.available || state.attention.has_problem() {
        return (gettext("Attention required"), Tone::Warning);
    }
    match state.summary {
        Summary::Synchronized => (gettext("Synchronized"), Tone::Success),
        Summary::Synchronizing => (gettext("Synchronizing"), Tone::Neutral),
        Summary::Paused => (gettext("Synchronization paused"), Tone::Neutral),
        Summary::NeedsAttention | Summary::Stopped | Summary::Unavailable => {
            (gettext("Attention required"), Tone::Warning)
        }
        _ => (gettext("Verifying synchronization"), Tone::Neutral),
    }
}

/// Status of the global Home card. Problems keep precedence over an automatic
/// pause, which is never presented as a problem.
pub(crate) fn home(health: SyncHealth, paused: Option<PauseReason>) -> StatusPresentation {
    let status = self::health(health);
    match paused {
        Some(reason) if !status.actionable => StatusPresentation::new(
            "Synchronization paused",
            pause_description(reason),
            "media-playback-pause-symbolic",
            Tone::Neutral,
            false,
        ),
        _ => status,
    }
}

/// Untranslated explanation of an automatic pause.
fn pause_description(reason: PauseReason) -> &'static str {
    match reason {
        PauseReason::MeteredNetwork => "Paused automatically on a metered connection.",
        PauseReason::Battery => "Paused automatically while on battery power.",
        PauseReason::PowerSaver => "Paused automatically in power saver mode.",
    }
}

/// Registered provider name, or the provider key when it is not registered.
pub(crate) fn provider_name(provider: &str) -> String {
    crate::services::setup::list_providers()
        .into_iter()
        .find(|registered| registered.id.0 == provider)
        .map_or_else(|| provider.to_owned(), |registered| registered.name)
}

/// Generic account name used where the personal name must not be shown.
/// `position` counts from one in card order.
pub(crate) fn generic_account_name(position: usize) -> String {
    gettext("Account {number}").replace("{number}", &position.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_replaces_only_routine_home_states() {
        let paused = Some(PauseReason::Battery);
        for value in [SyncHealth::Healthy, SyncHealth::Checking] {
            let status = home(value, paused);
            assert_eq!(status.title, "Synchronization paused");
            assert_eq!(status.icon, "media-playback-pause-symbolic");
            assert!(!status.actionable);
        }
        for value in [
            SyncHealth::Stalled,
            SyncHealth::Pending,
            SyncHealth::NeedsAttention,
        ] {
            assert_eq!(home(value, paused), health(value));
            assert!(home(value, paused).actionable);
        }
        assert_eq!(home(SyncHealth::Healthy, None), health(SyncHealth::Healthy));
    }

    #[test]
    fn tones_map_to_public_keys_and_style_classes() {
        assert_eq!(health(SyncHealth::Healthy).tone.key(), "success");
        assert_eq!(health(SyncHealth::Checking).tone.style_class(), None);
        assert_eq!(
            health(SyncHealth::NeedsAttention).tone.style_class(),
            Some("warning")
        );
        assert_eq!(generic_account_name(2), "Account 2");
    }
}
