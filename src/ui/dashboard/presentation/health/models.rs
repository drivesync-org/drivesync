//! Presentation shared by the dashboard card and account rows.
use drivesync_engine::sync_view::Summary;
use gettextrs::gettext;

pub(in crate::ui::dashboard) fn presentation(
    summary: Summary,
) -> (String, &'static str, &'static str) {
    let (title, icon, style) = match summary {
        Summary::NotStarted => (
            gettext("Synchronization not started"),
            "media-playback-stop-symbolic",
            "",
        ),
        Summary::Starting => (
            gettext("Preparing synchronization"),
            "content-loading-symbolic",
            "",
        ),
        Summary::Synchronizing => (
            gettext("Synchronizing files"),
            "network-transmit-receive-symbolic",
            "",
        ),
        Summary::Checking => (gettext("Checking files"), "view-refresh-symbolic", ""),
        Summary::Waiting => (
            gettext("Waiting to continue"),
            "media-playback-pause-symbolic",
            "",
        ),
        Summary::NeedsAttention => (
            gettext("Attention required"),
            "dialog-warning-symbolic",
            "warning",
        ),
        Summary::Synchronized => (gettext("Synchronized"), "object-select-symbolic", "success"),
        Summary::Unverified => (
            gettext("Files not yet verified"),
            "dialog-information-symbolic",
            "",
        ),
        Summary::Stopping => (
            gettext("Stopping synchronization"),
            "media-playback-stop-symbolic",
            "",
        ),
        Summary::Stopped => (
            gettext("Synchronization stopped"),
            "media-playback-stop-symbolic",
            "",
        ),
        Summary::Unavailable => (
            gettext("Synchronization unavailable"),
            "action-unavailable-symbolic",
            "",
        ),
    };
    (title, icon, style)
}

/// Remote usage only; a missing total does not imply unlimited capacity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui::dashboard) struct StorageUsageData {
    pub(in crate::ui::dashboard) used_bytes: u64,
    pub(in crate::ui::dashboard) total_bytes: Option<u64>,
}

/// Presentation snapshot for a single linked account, keyed by stable ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui::dashboard) struct AccountHealthData {
    pub(in crate::ui::dashboard) id: String,
    pub(in crate::ui::dashboard) display_name: String,
    pub(in crate::ui::dashboard) provider_name: String,
    pub(in crate::ui::dashboard) provider_icon_svg: Option<String>,
    pub(in crate::ui::dashboard) summary: Summary,
    pub(in crate::ui::dashboard) storage: Option<StorageUsageData>,
}
