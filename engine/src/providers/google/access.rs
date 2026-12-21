//! Google identity lookup and token refresh for Accounts.
use super::provider::{Access, Identity, OAuthClient, ProviderTokens};
use super::{credentials::Credentials, AccountsError, AccountsFailure, AccountsResult};
use crate::providers::google::*;

pub(super) struct GoogleAccess {
    pub client: GoogleDriveClient,
    pub config: GoogleOAuthConfig,
}
fn failure(error: GoogleApiFailure) -> AccountsFailure {
    let kind = match error.kind {
        GoogleApiError::InvalidGrant
        | GoogleApiError::AuthenticationRequired
        | GoogleApiError::ReauthorizationRequired
        | GoogleApiError::PermissionDenied
        | GoogleApiError::InsufficientScope => AccountsError::AuthorizationFailed,
        _ => AccountsError::ProviderUnavailable,
    };
    let mut failure = AccountsFailure::new(kind);
    failure.retryable = error.retryable;
    failure
}
impl Access for GoogleAccess {
    fn credentials_available(&self, value: &Credentials) -> bool {
        match &value.client {
            Some(client) => oauth_config(client).is_some_and(|config| !config.client_id.is_empty()),
            None => !self.config.client_id.is_empty(),
        }
    }
    fn identity(&self, runtime: &tokio::runtime::Handle, access: &str) -> AccountsResult<Identity> {
        let session = GoogleSession::new("identity-verification", access);
        let info = runtime
            .block_on(self.client.get_userinfo(&session))
            .map_err(failure)?;
        Ok(Identity {
            subject: info.sub,
            email: info.email,
            name: info.name,
        })
    }
    fn refresh(
        &self,
        runtime: &tokio::runtime::Handle,
        value: &Credentials,
    ) -> AccountsResult<ProviderTokens> {
        let token = value
            .refresh
            .as_deref()
            .ok_or_else(|| AccountsFailure::new(AccountsError::AuthorizationFailed))?;
        let saved = match &value.client {
            Some(client) => Some(
                oauth_config(client)
                    .ok_or_else(|| AccountsFailure::new(AccountsError::AuthorizationFailed))?,
            ),
            None => None,
        };
        let config = saved.as_ref().unwrap_or(&self.config);
        if config.client_id.is_empty() {
            return Err(AccountsFailure::new(AccountsError::AuthorizationFailed));
        }
        runtime
            .block_on(self.client.refresh_access_token(config, token))
            .map(tokens)
            .map_err(failure)
    }
    /// A refresh token belongs to the client that obtained it.
    fn same_client(&self, a: &OAuthClient, b: &OAuthClient) -> bool {
        matches!((oauth_config(a), oauth_config(b)), (Some(a), Some(b)) if a.client_id == b.client_id)
    }
}
