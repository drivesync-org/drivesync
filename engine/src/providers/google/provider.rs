//! Google Drive as an Engine [`Provider`].
use super::{
    folders,
    observation::{GoogleObserverProvider, GoogleObserverSession},
    GoogleDriveClient,
};
use crate::{
    accounts::ProviderSessionHandle,
    detectors::observation::remote::interfaces::{AuthorizedSession, RemoteObserverProvider},
    models::{AccountId, ProviderId},
    providers::{
        contract::ProviderFuture, ConnectionMethod, ContentStrategy, Provider, RegisteredProvider,
    },
    EngineResult, RemoteFolder, RemoteFolderPage,
};
use std::{any::Any, num::NonZeroU64, sync::Arc};

/// Identity of Google Drive in accounts and synchronization roots.
pub(crate) const ID: &str = "google";

/// Drive reports SHA-256 content digests, so local replicas are hashed the same way.
pub(crate) const CONTENT_STRATEGY: ContentStrategy = ContentStrategy::Sha256;

/// Catalog entry, available without an Engine.
pub(crate) fn catalog() -> RegisteredProvider {
    RegisteredProvider {
        id: ProviderId(ID.into()),
        name: "Google Drive".into(),
        icon_svg: include_str!("assets/drive.svg"),
        connection_method: ConnectionMethod::Google,
    }
}

/// Google Drive requests share one client, its connection pool and its transfer limits.
pub(crate) struct GoogleProvider {
    id: ProviderId,
    client: GoogleDriveClient,
}

impl GoogleProvider {
    pub(crate) fn new(client: GoogleDriveClient) -> Self {
        Self {
            id: ProviderId(ID.into()),
            client,
        }
    }

    /// The shared client, for Google specialists compiled inside other Engine modules.
    pub(crate) fn client(&self) -> &GoogleDriveClient {
        &self.client
    }
}

impl Provider for GoogleProvider {
    fn id(&self) -> &ProviderId {
        &self.id
    }

    fn observer(&self) -> Arc<dyn RemoteObserverProvider> {
        Arc::new(GoogleObserverProvider {
            client: self.client.clone(),
        })
    }

    fn observer_session(
        &self,
        account_id: &AccountId,
        session: &ProviderSessionHandle,
    ) -> Box<dyn AuthorizedSession> {
        Box::new(GoogleObserverSession {
            account_id: account_id.clone(),
            provider_id: self.id.clone(),
            session: session.google().clone(),
        })
    }

    fn remote_folder(
        &self,
        session: &ProviderSessionHandle,
        id: String,
    ) -> ProviderFuture<EngineResult<RemoteFolder>> {
        Box::pin(folders::get(
            self.client.clone(),
            session.google().clone(),
            id,
        ))
    }

    fn remote_folder_root(
        &self,
        session: &ProviderSessionHandle,
    ) -> ProviderFuture<EngineResult<RemoteFolder>> {
        Box::pin(folders::root(self.client.clone(), session.google().clone()))
    }

    fn list_remote_folders(
        &self,
        session: &ProviderSessionHandle,
        parent: String,
        page_token: Option<String>,
    ) -> ProviderFuture<EngineResult<RemoteFolderPage>> {
        Box::pin(folders::list(
            self.client.clone(),
            session.google().clone(),
            parent,
            page_token,
        ))
    }

    fn set_transfer_limits(&self, download: Option<NonZeroU64>, upload: Option<NonZeroU64>) {
        self.client.set_transfer_limits(download, upload);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
