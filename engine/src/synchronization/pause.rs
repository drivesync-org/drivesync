//! Engine-wide automatic pause requested by the application from system conditions.

/// Why automatic synchronization is suspended. A pause is never an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PauseReason {
    /// The active network connection is metered or otherwise limited.
    MeteredNetwork,
    /// The device runs on battery power.
    Battery,
    /// The system power profile is power saving.
    PowerSaver,
}

/// While set, sessions admit no new automatic effects and routine periodic checks
/// stop. Effects already running finish; queued and pending work is preserved, and
/// everything resumes when the pause is cleared. Filesystem events and refresh
/// requests are still observed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutomaticPause {
    pub reason: PauseReason,
    /// Explicit user requests to download on-demand content are still served.
    pub allow_explicit_downloads: bool,
}
