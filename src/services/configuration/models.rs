//! Completed account configuration values.
use drivesync_engine::AccountId;
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Configuration {
    pub on_demand: bool,
    pub preferences: drivesync_engine::SynchronizationPreferences,
    pub account_id: AccountId,
    /// URI whose path is accessible to the Engine inside the sandbox.
    pub local_uri: String,
    /// Native path retained for user-facing presentation only.
    pub local_display_path: String,
    pub remote_id: String,
    pub remote_path: String,
}

/// What happened to the synchronization of choices that were already saved.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Start {
    Started,
    /// It did not start for a passing reason and is being tried again automatically.
    Retrying,
    /// It needs the user; carries the translated cause.
    Blocked(String),
}

/// Choices that were checked and stored, whether or not they are synchronizing.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Saved {
    #[serde(flatten)]
    pub configuration: Configuration,
    pub start: Start,
}
