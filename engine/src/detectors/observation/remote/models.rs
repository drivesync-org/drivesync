//! Requests, results, scopes, and errors for provider-specific remote observers.

use super::activity::Step;
use crate::{
    detectors::observation::models::{ObservationCoverage, ObservationScope, RemoteObservation},
    models::{AccountId, ProviderId, RemoteId, SyncRootId},
};

/// Fixed account, provider, and root scope for remote observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteScope {
    /// Account whose authorized session will be used.
    pub account_id: AccountId,
    /// Provider selected from the account configuration.
    pub provider_id: ProviderId,
    /// Local synchronization root associated with the remote root.
    pub sync_root_id: SyncRootId,
    /// Provider identity of the selected remote root.
    pub remote_root_id: RemoteId,
}

/// Provider-bound configuration used to construct one remote observer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteObserverConfig {
    /// Account whose authorization and remote inventory are in scope.
    pub account_id: AccountId,
    /// Provider selected from the account configuration.
    pub provider_id: ProviderId,
    /// Local synchronization root associated with the remote root.
    pub sync_root_id: SyncRootId,
    /// Provider identity of the selected remote root.
    pub remote_root_id: RemoteId,
}

impl RemoteObserverConfig {
    /// The scope shared by every item this observer reports.
    pub(crate) fn observation_scope(&self) -> std::sync::Arc<ObservationScope> {
        std::sync::Arc::new(ObservationScope {
            account_id: self.account_id.clone(),
            provider_id: self.provider_id.clone(),
            sync_root_id: self.sync_root_id.clone(),
        })
    }
}

/// Remote scope and observation behavior requested for one observer round.
#[derive(Debug, Clone)]
pub(crate) struct RemoteObserveRequest {
    /// None verifies all content; Some verifies only these conventional or requested replicas.
    pub content_required: Option<std::collections::BTreeSet<RemoteId>>,
    /// Account, provider, and root isolation boundary.
    pub scope: RemoteScope,
    /// Whether to capture an initial, incremental, or recovery view.
    pub mode: RemoteObserveMode,
    /// Optional upper bound on provider pages to read in this round.
    pub page_budget: Option<u64>,
    /// Persisted identities to recheck when missing, including after restart.
    pub known_remote_ids: Vec<RemoteId>,
    /// The observer revision of an unchanged view the caller already holds for this round's
    /// collection epoch; see [`RemoteObserveResult::quiet_revision`].
    pub held_revision: Option<u64>,
}

/// Remote observation round strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemoteObserveMode {
    /// Capture an initial view of the configured root.
    Initial,
    /// Read changes since a provider-specific continuation point.
    Incremental,
    /// Rebuild a view after an interrupted or invalid capture.
    Recovery,
}

/// Opaque continuation value interpretable only by its originating provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderCursor {
    /// Provider that created and understands this cursor.
    pub provider_id: ProviderId,
    /// Opaque provider-defined value.
    pub value: String,
}

/// Observations and coverage returned by one remote observer round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteObserveResult {
    /// Normalized remote item evidence collected during this round.
    pub observations: Vec<std::sync::Arc<RemoteObservation>>,
    /// Whether the declared scope was examined completely enough to reason about absence.
    pub coverage: ObservationCoverage,
    /// Optional provider-owned continuation for a later round.
    pub continuation: Option<ProviderCursor>,
    /// Whether the provider reports additional pages beyond this round.
    pub has_more: bool,
    /// Set when the observations are the observer's complete view at this revision with no
    /// change reported in the round. An observer that finds nothing new at the revision named
    /// by [`RemoteObserveRequest::held_revision`] returns no observations and sets `unchanged`,
    /// sparing a copy of the whole view that would only be compared and discarded.
    pub quiet_revision: Option<u64>,
    /// The held view is still current; `observations` is empty and must not be delivered.
    pub unchanged: bool,
}

/// Sanitized failure categories for remote observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemoteObserverError {
    /// No observer was registered for the requested provider.
    UnsupportedProvider,
    /// The account requires a valid authorized session.
    AuthorizationRequired,
    /// The provider denied access to the configured scope or metadata.
    PermissionDenied,
    /// The provider or network is temporarily unavailable.
    Unavailable,
    /// The requested scope could not be examined with sufficient coverage.
    IncompleteCoverage,
    /// The supplied provider continuation cannot be used.
    InvalidCursor,
    /// The caller cancelled this observation round.
    Cancelled,
}

impl std::fmt::Display for RemoteObserverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Remote observation failed: {self:?}")
    }
}

impl std::error::Error for RemoteObserverError {}

/// Sanitized provider facts behind a failed request. Never holds credentials, item
/// identities, response bodies or provider messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderFailure {
    /// Stable provider category, such as `PermissionDenied`.
    pub category: String,
    /// The step of the round that was refused.
    pub step: Step,
    pub http_status: Option<u16>,
    /// Reason code reported by the provider, already validated as a safe identifier.
    pub reason: Option<String>,
    pub retry_after_seconds: Option<u64>,
}

/// A failed round and, when a provider request caused it, what the provider reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteObserveFailure {
    pub kind: RemoteObserverError,
    /// Whether the observer kept what it had read, so an incremental round continues from
    /// there. Otherwise only a recovery round, which reads the scope again, is conclusive.
    pub resumable: bool,
    /// Pages accepted in the failed round.
    pub pages_read: u64,
    pub provider: Option<Box<ProviderFailure>>,
}

impl RemoteObserveFailure {
    /// Whether the credentials were there but the keyring that holds them was locked.
    pub(crate) fn keyring_locked(&self) -> bool {
        self.provider.as_ref().is_some_and(|provider| {
            provider.step == Step::Session
                && provider.category
                    == format!("{:?}", crate::accounts::AccountsError::SecureStorageLocked)
        })
    }

    /// One line for the log and the diagnostic page.
    pub(crate) fn describe(&self) -> String {
        use std::fmt::Write;
        let Some(provider) = &self.provider else {
            return format!("{:?}", self.kind);
        };
        let mut text = format!("{} during {:?}", provider.category, provider.step);
        if let Some(status) = provider.http_status {
            let _ = write!(text, ", HTTP {status}");
            let reason = provider.reason.as_deref().unwrap_or("not reported");
            let _ = write!(text, ", reason: {reason}");
        } else if let Some(reason) = &provider.reason {
            let _ = write!(text, ", reason: {reason}");
        }
        if let Some(seconds) = provider.retry_after_seconds {
            let _ = write!(text, ", retry after {seconds} s");
        }
        text
    }
}

impl From<RemoteObserverError> for RemoteObserveFailure {
    fn from(kind: RemoteObserverError) -> Self {
        Self {
            kind,
            resumable: false,
            pages_read: 0,
            provider: None,
        }
    }
}

#[cfg(test)]
impl PartialEq<RemoteObserverError> for RemoteObserveFailure {
    fn eq(&self, kind: &RemoteObserverError) -> bool {
        self.kind == *kind
    }
}
