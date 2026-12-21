//! A provider with no remote storage, for tests that the Engine selects providers only
//! through the [`Provider`] contract.
use super::{OAuthSignIn, Provider, ProviderCapabilities};
use crate::{
    accounts::ProviderSessionHandle,
    detectors::observation::remote::{
        interfaces::{AuthorizedSession, RemoteObserver, RemoteObserverProvider},
        models::{RemoteObserverConfig, RemoteObserverError},
    },
    models::{AccountId, ProviderId},
    providers::contract::ProviderFuture,
    AccountsError, EngineError, EngineErrorKind, EngineResult, RemoteFolder, RemoteFolderPage,
};
use std::{any::Any, num::NonZeroU64, sync::Arc};

pub(crate) struct StubProvider {
    pub id: ProviderId,
    pub capabilities: ProviderCapabilities,
}

impl StubProvider {
    /// A provider whose storage the Engine could synchronize.
    pub(crate) fn synchronizable(id: &str) -> Self {
        Self {
            id: ProviderId(id.into()),
            capabilities: ProviderCapabilities {
                reserved_ids: true,
                case_sensitive_names: true,
            },
        }
    }
}

struct Session(AccountId, ProviderId);

impl AuthorizedSession for Session {
    fn account_id(&self) -> &AccountId {
        &self.0
    }
    fn provider_id(&self) -> &ProviderId {
        &self.1
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct NoObserver;

impl RemoteObserverProvider for NoObserver {
    fn create(
        &self,
        _: RemoteObserverConfig,
    ) -> Result<Box<dyn RemoteObserver>, RemoteObserverError> {
        Err(RemoteObserverError::Unavailable)
    }
}

fn unsupported<T: Send + 'static>() -> ProviderFuture<EngineResult<T>> {
    Box::pin(async {
        Err(EngineError::new(EngineErrorKind::Accounts(
            AccountsError::UnsupportedProvider,
        )))
    })
}

impl Provider for StubProvider {
    fn id(&self) -> &ProviderId {
        &self.id
    }
    fn sign_in(&self) -> Option<&dyn OAuthSignIn> {
        None
    }
    fn capabilities(&self) -> ProviderCapabilities {
        self.capabilities
    }
    fn observer(&self) -> Arc<dyn RemoteObserverProvider> {
        Arc::new(NoObserver)
    }
    fn observer_session(
        &self,
        account_id: &AccountId,
        _: &ProviderSessionHandle,
    ) -> Box<dyn AuthorizedSession> {
        Box::new(Session(account_id.clone(), self.id.clone()))
    }
    fn remote_folder(
        &self,
        _: &ProviderSessionHandle,
        _: String,
    ) -> ProviderFuture<EngineResult<RemoteFolder>> {
        unsupported()
    }
    fn remote_folder_root(
        &self,
        _: &ProviderSessionHandle,
    ) -> ProviderFuture<EngineResult<RemoteFolder>> {
        unsupported()
    }
    fn list_remote_folders(
        &self,
        _: &ProviderSessionHandle,
        _: String,
        _: Option<String>,
    ) -> ProviderFuture<EngineResult<RemoteFolderPage>> {
        unsupported()
    }
    fn set_transfer_limits(&self, _: Option<NonZeroU64>, _: Option<NonZeroU64>) {}
    fn as_any(&self) -> &dyn Any {
        self
    }
}
