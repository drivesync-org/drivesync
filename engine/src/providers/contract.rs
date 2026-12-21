//! The contract each built-in provider implements, and the registry that selects one by
//! the provider identity stored in each account.
//!
//! Engine modules reach a provider only through this contract. Specialists that need a
//! module's private types, such as the remote executor of Operations, are compiled inside
//! that module and recover their provider's runtime state through [`Provider::as_any`].
use crate::{
    accounts::{OAuthClient, ProviderSessionHandle, ProviderTokens},
    detectors::observation::remote::interfaces::{AuthorizedSession, RemoteObserverProvider},
    models::{AccountId, ProviderId},
    EngineErrorKind, EngineResult, RemoteFolder, RemoteFolderPage,
};
use std::{
    any::Any, collections::BTreeMap, future::Future, num::NonZeroU64, path::PathBuf, pin::Pin,
    sync::Arc,
};

/// Owned future of one provider request; it borrows nothing from its caller.
pub(crate) type ProviderFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// One remote storage service compiled into the Engine.
pub(crate) trait Provider: Send + Sync {
    /// Identity stored in accounts and synchronization roots.
    fn id(&self) -> &ProviderId;

    /// Browser sign-in, when the provider offers one.
    fn sign_in(&self) -> Option<&dyn OAuthSignIn>;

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

/// OAuth 2.0 authorization code flow with PKCE and a loopback redirect.
///
/// The Engine owns the attempt: loopback listener, state, verifier, expiry and account
/// persistence. The provider owns its endpoints, its clients and the scopes it requires.
pub(crate) trait OAuthSignIn: Send + Sync {
    /// The client of accounts that saved none of their own, if the application has one.
    fn default_client(&self) -> Option<OAuthClient>;

    /// Why sign-in cannot start without a usable client or redirect address.
    fn unavailable(&self) -> EngineErrorKind;

    /// Reads a client from a credentials file the user selected.
    fn import_client(&self, file: PathBuf) -> ProviderFuture<EngineResult<OAuthClient>>;

    /// Redirect addresses registered for `client`.
    fn redirect_uris(&self, client: &OAuthClient) -> Vec<String>;

    /// The address that asks the user for consent.
    fn authorization_url(
        &self,
        client: &OAuthClient,
        redirect: &str,
        state: &str,
        code_challenge: &str,
    ) -> EngineResult<String>;

    /// Exchanges an authorization code, failing with `AuthorizationDenied` unless every
    /// scope the client requested was granted.
    fn exchange(
        &self,
        client: &OAuthClient,
        code: String,
        redirect: String,
        verifier: String,
    ) -> ProviderFuture<EngineResult<ProviderTokens>>;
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

    /// The providers shipped with the Engine. Google Drive requests share `google`, and
    /// `google_oauth` names the application's Google OAuth client file, if any.
    pub(crate) async fn built_in(
        google: super::google::GoogleDriveClient,
        google_oauth: Option<PathBuf>,
    ) -> Self {
        Self::new([
            Arc::new(super::google::GoogleProvider::open(google, google_oauth).await)
                as Arc<dyn Provider>,
        ])
    }

    /// Every registered provider.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Arc<dyn Provider>> {
        self.0.values()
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

    #[tokio::test]
    async fn registry_resolves_only_registered_identities() {
        let providers = Providers::built_in(Default::default(), None).await;
        let google = providers.get(&ProviderId("google".into())).unwrap();
        assert_eq!(google.id(), &ProviderId("google".into()));
        assert!(providers.get(&ProviderId("other".into())).is_none());
    }
}
