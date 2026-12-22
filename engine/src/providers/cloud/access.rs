//! Identity lookup and token renewal of cloud services for Accounts.
use super::provider::{Access, Identity, OAuthClient, ProviderTokens};
use super::{credentials::Credentials, AccountsError, AccountsFailure, AccountsResult};
use crate::providers::cloud::{oauth_app, CloudError, CloudErrorKind, Service};
use std::sync::Arc;

pub(super) struct CloudAccess(pub Arc<Service>);

fn failure(error: CloudError) -> AccountsFailure {
    let mut failure = AccountsFailure::new(match error.kind {
        CloudErrorKind::AuthorizationRequired | CloudErrorKind::PermissionDenied => {
            AccountsError::AuthorizationFailed
        }
        _ => AccountsError::ProviderUnavailable,
    });
    failure.retryable = error.retryable();
    failure
}

impl Access for CloudAccess {
    fn credentials_available(&self, value: &Credentials) -> bool {
        match &value.client {
            Some(client) => oauth_app(client).is_some(),
            None => self.0.app.is_some(),
        }
    }

    fn identity(&self, runtime: &tokio::runtime::Handle, access: &str) -> AccountsResult<Identity> {
        let person = runtime
            .block_on(self.0.storage.person(access))
            .map_err(failure)?;
        Ok(Identity {
            subject: person.subject,
            email: person.email,
            name: person.name,
        })
    }

    fn refresh(
        &self,
        runtime: &tokio::runtime::Handle,
        value: &Credentials,
    ) -> AccountsResult<ProviderTokens> {
        let denied = || AccountsFailure::new(AccountsError::AuthorizationFailed);
        let app = match &value.client {
            Some(client) => oauth_app(client),
            None => self.0.app.clone(),
        }
        .ok_or_else(denied)?;
        let token = value.refresh.as_deref().ok_or_else(denied)?;
        runtime
            .block_on(self.0.authorization.refresh(&self.0.http, &app, token))
            .map_err(failure)
    }

    /// A refresh token belongs to the application that obtained it.
    fn same_client(&self, a: &OAuthClient, b: &OAuthClient) -> bool {
        matches!((oauth_app(a), oauth_app(b)), (Some(a), Some(b)) if a.client_id == b.client_id)
    }
}
