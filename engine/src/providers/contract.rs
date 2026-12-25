//! The contract each built-in provider implements, and the registry that selects one by
//! the provider identity stored in each account.
//!
//! Engine modules reach a provider only through this contract. Specialists that need a
//! module's private types, such as the remote executor of Operations, are compiled inside
//! that module and recover their provider's runtime state through [`Provider::as_any`].
use super::cloud::CloudProvider;
use crate::{
    accounts::{OAuthClient, ProviderSessionHandle, ProviderTokens},
    connection::remote_folders::remote_error,
    detectors::observation::remote::interfaces::{AuthorizedSession, RemoteObserverProvider},
    models::{AccountId, ProviderId, RemoteId},
    EngineErrorKind, EngineResult, RemoteFolder, RemoteFolderErrorKind, RemoteFolderPage,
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

    /// How the provider's storage behaves where providers differ.
    fn capabilities(&self) -> ProviderCapabilities;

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

    /// The current web address of a native document whose identity gives none.
    fn document_address(
        &self,
        _: &ProviderSessionHandle,
        _: RemoteId,
    ) -> ProviderFuture<EngineResult<String>> {
        Box::pin(async { Err(remote_error(RemoteFolderErrorKind::InvalidRequest)) })
    }

    /// Aggregate transfer rates in bytes per second; `None` is unlimited.
    fn set_transfer_limits(&self, download: Option<NonZeroU64>, upload: Option<NonZeroU64>);

    /// Drops what the provider keeps in memory about an account that was disconnected.
    fn forget_account(&self, _: &AccountId) {}

    /// Concrete provider, for specialists compiled inside other Engine modules.
    fn as_any(&self) -> &dyn Any;
}

/// Storage behaviors that differ between providers and that Engine safety depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProviderCapabilities {
    /// The identity of a new remote item can be reserved before its content is sent, so an
    /// interrupted creation is resumed or confirmed under that identity, never repeated.
    pub reserved_ids: bool,
    /// A folder never holds two items under one name, and creating an item fails while its
    /// name is taken. An interrupted creation is confirmed or repeated by name.
    pub unique_names: bool,
}

impl ProviderCapabilities {
    /// Whether the Engine can synchronize safely with this storage: a creation whose answer
    /// was lost must never be able to produce a second item.
    pub(crate) fn synchronizable(self) -> bool {
        self.reserved_ids || self.unique_names
    }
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

    /// Whether the port of a redirect address must be the registered one. Otherwise the
    /// Engine listens on any free port, as RFC 8252 allows for loopback addresses.
    fn fixed_redirect_ports(&self) -> bool {
        false
    }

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
    ///
    /// OneDrive is registered but not offered by [`super::list_providers`]: so far it was
    /// only exercised against a simulated server.
    pub(crate) async fn built_in(
        google: super::google::GoogleDriveClient,
        google_oauth: Option<PathBuf>,
        clouds: [CloudProvider; 2],
    ) -> Self {
        let google = super::google::GoogleProvider::open(google, google_oauth).await;
        Self::new(
            std::iter::once(Arc::new(google) as Arc<dyn Provider>).chain(
                clouds
                    .into_iter()
                    .map(|cloud| Arc::new(cloud) as Arc<dyn Provider>),
            ),
        )
    }

    /// Every registered provider.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Arc<dyn Provider>> {
        self.0.values()
    }

    /// The provider registered under `id`, if any.
    pub(crate) fn get(&self, id: &ProviderId) -> Option<Arc<dyn Provider>> {
        self.0.get(id).cloned()
    }

    /// Drops what any provider keeps in memory about a disconnected account.
    pub(crate) fn forget_account(&self, account: &AccountId) {
        for provider in self.0.values() {
            provider.forget_account(account);
        }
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
        let providers = Providers::built_in(
            Default::default(),
            None,
            [
                super::super::dropbox::provider(),
                super::super::onedrive::provider(),
            ],
        )
        .await;
        let google = providers.get(&ProviderId("google".into())).unwrap();
        assert_eq!(google.id(), &ProviderId("google".into()));
        assert!(providers.get(&ProviderId("other".into())).is_none());
    }

    #[test]
    fn a_repeated_identity_keeps_the_first_registration() {
        let first = super::super::stub::StubProvider::synchronizable("example");
        let mut second = super::super::stub::StubProvider::synchronizable("example");
        second.capabilities.reserved_ids = false;
        let providers = Providers::new([
            Arc::new(first) as Arc<dyn Provider>,
            Arc::new(second) as Arc<dyn Provider>,
        ]);
        let registered = providers.get(&ProviderId("example".into())).unwrap();
        assert!(registered.capabilities().reserved_ids);
        assert_eq!(providers.iter().count(), 1);
    }

    #[test]
    fn synchronization_requires_creations_that_cannot_be_duplicated() {
        for (reserved_ids, unique_names) in
            [(true, true), (true, false), (false, true), (false, false)]
        {
            assert_eq!(
                ProviderCapabilities {
                    reserved_ids,
                    unique_names,
                }
                .synchronizable(),
                reserved_ids || unique_names
            );
        }
    }
}
