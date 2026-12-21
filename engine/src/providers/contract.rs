//! The contract each built-in provider implements, and the registry that selects one by
//! the provider identity stored in each account.
//!
//! Engine modules reach a provider only through this contract. Specialists that need a
//! module's private types, such as the remote executor of Operations, are compiled inside
//! that module and recover their provider's runtime state through [`Provider::as_any`].
use crate::{
    accounts::ProviderSessionHandle,
    detectors::observation::remote::interfaces::{AuthorizedSession, RemoteObserverProvider},
    models::{AccountId, ProviderId},
    EngineResult, RemoteFolder, RemoteFolderPage,
};
use std::{any::Any, collections::BTreeMap, future::Future, num::NonZeroU64, pin::Pin, sync::Arc};

/// Owned future of one provider request; it borrows nothing from its caller.
pub(crate) type ProviderFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// One remote storage service compiled into the Engine.
pub(crate) trait Provider: Send + Sync {
    /// Identity stored in accounts and synchronization roots.
    fn id(&self) -> &ProviderId;

    /// Constructor of read-only observers for scopes of this provider.
    fn observer(&self) -> Arc<dyn RemoteObserverProvider>;

    /// The account session in the form accepted by this provider's observers.
    fn observer_session(
        &self,
        account_id: &AccountId,
        session: &ProviderSessionHandle,
    ) -> Box<dyn AuthorizedSession>;

    /// Revalidates one folder identity without changing the remote storage.
    fn remote_folder(
        &self,
        session: &ProviderSessionHandle,
        id: String,
    ) -> ProviderFuture<EngineResult<RemoteFolder>>;

    /// The root folder of the account.
    fn remote_folder_root(
        &self,
        session: &ProviderSessionHandle,
    ) -> ProviderFuture<EngineResult<RemoteFolder>>;

    /// One page of the immediate, non-trashed child folders of `parent`.
    fn list_remote_folders(
        &self,
        session: &ProviderSessionHandle,
        parent: String,
        page_token: Option<String>,
    ) -> ProviderFuture<EngineResult<RemoteFolderPage>>;

    /// Aggregate transfer rates in bytes per second; `None` is unlimited.
    fn set_transfer_limits(&self, download: Option<NonZeroU64>, upload: Option<NonZeroU64>);

    /// Concrete provider, for specialists compiled inside other Engine modules.
    fn as_any(&self) -> &dyn Any;
}

/// Providers registered for one Engine, keyed by identity. Clones share the providers.
///
/// There is no default provider: an unknown identity is reported as unsupported by each
/// caller, never served by another provider.
#[derive(Clone)]
pub(crate) struct Providers(Arc<BTreeMap<ProviderId, Arc<dyn Provider>>>);

impl Providers {
    /// Registers each provider once; a repeated identity keeps the first registration.
    pub(crate) fn new(providers: impl IntoIterator<Item = Arc<dyn Provider>>) -> Self {
        let mut registered = BTreeMap::new();
        for provider in providers {
            registered.entry(provider.id().clone()).or_insert(provider);
        }
        Self(Arc::new(registered))
    }

    /// The providers shipped with the Engine, sharing `google` for Google Drive requests.
    pub(crate) fn built_in(google: super::google::GoogleDriveClient) -> Self {
        Self::new([Arc::new(super::google::GoogleProvider::new(google)) as Arc<dyn Provider>])
    }

    /// The provider registered under `id`, if any.
    pub(crate) fn get(&self, id: &ProviderId) -> Option<Arc<dyn Provider>> {
        self.0.get(id).cloned()
    }

    /// Applies Engine-wide transfer rates to every provider.
    pub(crate) fn set_transfer_limits(
        &self,
        download: Option<NonZeroU64>,
        upload: Option<NonZeroU64>,
    ) {
        for provider in self.0.values() {
            provider.set_transfer_limits(download, upload);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_resolves_only_registered_identities() {
        let providers = Providers::built_in(Default::default());
        let google = providers.get(&ProviderId("google".into())).unwrap();
        assert_eq!(google.id(), &ProviderId("google".into()));
        assert!(providers.get(&ProviderId("other".into())).is_none());
    }
}
