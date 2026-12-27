//! Accounts-owned adaptation of provider authorizations; no HTTP here.
use super::*;
use credentials::Credentials;

/// OAuth 2.0 bearer tokens granted or renewed by a provider. Secret fields never appear
/// in `Debug` output.
#[derive(Clone, Default)]
pub struct ProviderTokens {
    pub access_token: String,
    pub token_type: String,
    /// Lifetime of the access token in seconds.
    pub expires_in: u64,
    /// Absent when the provider keeps the previous refresh token valid.
    pub refresh_token: Option<String>,
}
impl std::fmt::Debug for ProviderTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProviderTokens { .. }")
    }
}

/// The OAuth client an account was authorized with. Its content belongs to the provider
/// and is stored with the account's credentials.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub(crate) struct OAuthClient(pub(crate) serde_json::Value);
impl std::fmt::Debug for OAuthClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OAuthClient(..)")
    }
}

/// An already obtained provider authorization. Secret fields remain private.
pub struct ProviderAuthorizationHandle {
    pub(crate) provider: ProviderId,
    pub(crate) tokens: ProviderTokens,
    /// The client that obtained the tokens, kept to renew them later.
    pub(crate) client: Option<OAuthClient>,
}
impl ProviderAuthorizationHandle {
    pub(crate) fn new(
        provider: ProviderId,
        tokens: ProviderTokens,
        client: Option<OAuthClient>,
    ) -> Self {
        Self {
            provider,
            tokens,
            client,
        }
    }
}
impl std::fmt::Debug for ProviderAuthorizationHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProviderAuthorizationHandle { .. }")
    }
}

/// Opaque session context of one account. The access token never leaves the Engine.
pub struct ProviderSessionHandle {
    pub(crate) account_id: AccountId,
    pub(crate) access_token: String,
    /// When the access ends, in milliseconds of Unix time.
    pub(crate) expires_at: i64,
}
impl ProviderSessionHandle {
    /// Whether the session must be acquired again before another request.
    pub(crate) fn expiring(&self) -> bool {
        expiring(self.expires_at)
    }
}

/// Access is renewed this long before it ends, so that the service does not refuse a request
/// sent just before. The recorded end is also slightly late, because it is counted from when
/// the answer arrived.
const RENEWAL_MARGIN_MILLIS: i64 = 5 * 60 * 1000;

pub(crate) fn expiring(expires_at: i64) -> bool {
    now().is_ok_and(|now| expires_at.saturating_sub(RENEWAL_MARGIN_MILLIS) <= now.unix_millis)
}
impl std::fmt::Debug for ProviderSessionHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderSessionHandle")
            .field("account_id", &self.account_id)
            .finish_non_exhaustive()
    }
}

pub(super) struct Identity {
    pub subject: String,
    pub email: Option<String>,
    pub name: Option<String>,
}

/// Identity lookup and token renewal of one provider, compiled inside Accounts so that it
/// can read the private credential envelope.
pub(super) trait Access: Send + Sync {
    fn credentials_available(&self, _value: &Credentials) -> bool {
        true
    }
    fn identity(&self, runtime: &tokio::runtime::Handle, access: &str) -> AccountsResult<Identity>;
    fn refresh(
        &self,
        runtime: &tokio::runtime::Handle,
        value: &Credentials,
    ) -> AccountsResult<ProviderTokens>;
    /// Whether two clients may share a refresh token.
    fn same_client(&self, a: &OAuthClient, b: &OAuthClient) -> bool {
        a == b
    }
}
