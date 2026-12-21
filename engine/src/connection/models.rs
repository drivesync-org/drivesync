//! Minimal application-facing types; provider credentials never cross this boundary.
use crate::accounts::{Account, AccountId, AccountsError};
use crate::models::ProviderId;
use std::path::PathBuf;
/// Bootstrap settings. Missing OAuth setup does not prevent local account use.
#[derive(Clone)]
pub struct EngineConfig {
    pub data_directory: PathBuf,
    pub application_id: String,
    /// The application's Google OAuth client file, used by Google Drive accounts that
    /// saved no client of their own.
    pub google_oauth_file: Option<PathBuf>,
}
/// A sign-in capability belonging to one engine instance, without a public constructor.
#[derive(Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct SignInId(pub(super) String);
impl std::fmt::Debug for SignInId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SignInId(..)")
    }
}
/// None adds an account of `provider`; Some reauthorizes that exact account identity,
/// which must belong to `provider`.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct BeginSignInRequest {
    pub provider: ProviderId,
    pub account_id: Option<AccountId>,
}
/// The only browser-facing data. Never contains tokens or the PKCE verifier.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct BeginSignInResult {
    pub connection_id: SignInId,
    pub authorization_url: String,
}
impl std::fmt::Debug for BeginSignInResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BeginSignInResult { .. }")
    }
}
/// Consume one pending sign-in attempt.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct FinishSignInRequest {
    pub connection_id: SignInId,
}
/// Success is returned only after Accounts securely persists authorization.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct FinishSignInResult {
    pub account: Account,
    pub created: bool,
}
/// Cancel without promising rollback of a commit already started.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct CancelSignInRequest {
    pub connection_id: SignInId,
}
/// False means absent, completed, or already committing.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct CancelSignInResult {
    pub cancelled: bool,
}
/// Official page where the user can fix a provider setup problem. Only validated provider
/// error metadata can construct it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RecoveryUrl(String);
impl RecoveryUrl {
    pub(crate) fn new(url: &str) -> Self {
        Self(url.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
/// Application-facing error category, independent of provider implementation types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum EngineErrorKind {
    InvalidConfiguration,
    AuthorizationUnavailable,
    InvalidOAuthCredentials,
    OAuthAccountMismatch,
    AttemptNotFound,
    AlreadyInProgress,
    Cancelled,
    TimedOut,
    AuthorizationDenied,
    InvalidCallback,
    ProviderUnavailable,
    Accounts(AccountsError),
    Internal,
    RemoteFolder(RemoteFolderErrorKind),
    Synchronization(crate::SynchronizationErrorKind),
}
/// Sanitized error, without backend text, OAuth codes or credential material.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EngineError {
    pub kind: EngineErrorKind,
    pub retryable: bool,
    pub message: String,
    /// Optional official recovery page. Never contains OAuth credentials or callback data.
    pub recovery_url: Option<Box<RecoveryUrl>>,
}
/// Result of an application request.
pub type EngineResult<T> = Result<T, EngineError>;
impl EngineError {
    pub(crate) fn new(kind: EngineErrorKind) -> Self {
        Self {
            kind,
            retryable: matches!(
                kind,
                EngineErrorKind::ProviderUnavailable | EngineErrorKind::TimedOut
            ),
            message: format!("Engine request failed: {kind:?}"),
            recovery_url: None,
        }
    }
}
impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for EngineError {}
impl From<crate::accounts::AccountsFailure> for EngineError {
    fn from(value: crate::accounts::AccountsFailure) -> Self {
        let mut error = Self::new(EngineErrorKind::Accounts(value.kind));
        error.retryable = value.retryable;
        error
    }
}

/// Metadata-only folder reference; IDs belong to the selected account's provider.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RemoteFolder {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
}
/// One page of immediate folders; continuation tokens are opaque.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RemoteFolderPage {
    pub folders: Vec<RemoteFolder>,
    pub next_page_token: Option<String>,
}
/// A read-only query scoped to one locally registered account.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct ListRemoteFoldersRequest {
    pub account_id: AccountId,
    pub parent_id: String,
    pub page_token: Option<String>,
}
/// Stable remote browsing failures; no server diagnostics or credentials escape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RemoteFolderErrorKind {
    AuthorizationRequired,
    ApiDisabled,
    PermissionDenied,
    NotFound,
    Unavailable,
    InvalidResponse,
    InvalidRequest,
}
