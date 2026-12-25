//! A cloud service as an Engine [`Provider`].
use super::{
    http::Http,
    oauth::{oauth_app, Authorization, OAuthApp},
    observation::{CloudObserverProvider, CloudSession},
    CloudError, CloudErrorKind, Item, ItemKind, Ledger, Storage,
};
use crate::{
    accounts::{OAuthClient, ProviderSessionHandle, ProviderTokens},
    connection::remote_folders::remote_error,
    detectors::observation::remote::interfaces::{AuthorizedSession, RemoteObserverProvider},
    models::{AccountId, ProviderId, RemoteId},
    providers::{contract::ProviderFuture, OAuthSignIn, Provider, ProviderCapabilities},
    EngineError, EngineErrorKind, EngineResult, RemoteFolder, RemoteFolderErrorKind,
    RemoteFolderPage,
};
use std::{
    any::Any,
    collections::BTreeMap,
    num::NonZeroU64,
    path::PathBuf,
    sync::{Arc, Mutex},
};

/// The requests of one service and the application that authorizes them.
pub(crate) struct Service {
    pub storage: Box<dyn Storage>,
    pub http: Http,
    pub authorization: Authorization,
    /// The application's own registration, when the service has one.
    pub app: Option<OAuthApp>,
}

/// Ledgers by account, shared by every observer and operator of one provider.
#[derive(Clone, Default)]
pub(crate) struct Ledgers(Arc<Mutex<BTreeMap<AccountId, Arc<Ledger>>>>);

impl Ledgers {
    pub(crate) fn account(&self, id: &AccountId) -> Arc<Ledger> {
        self.0
            .lock()
            .unwrap()
            .entry(id.clone())
            .or_default()
            .clone()
    }

    /// Releases the account's ledger once its last observer and operator are gone.
    fn forget(&self, id: &AccountId) {
        self.0.lock().unwrap().remove(id);
    }

    #[cfg(test)]
    pub(crate) fn holds(&self, id: &AccountId) -> bool {
        self.0.lock().unwrap().contains_key(id)
    }
}

pub(crate) struct CloudProvider {
    id: ProviderId,
    service: Arc<Service>,
    ledgers: Ledgers,
}

impl CloudProvider {
    pub(crate) fn new(id: &str, service: Service) -> Self {
        Self {
            id: ProviderId(id.into()),
            service: Arc::new(service),
            ledgers: Ledgers::default(),
        }
    }

    pub(crate) fn service(&self) -> Arc<Service> {
        self.service.clone()
    }

    pub(crate) fn ledgers(&self) -> Ledgers {
        self.ledgers.clone()
    }
}

fn folder(item: Item, parent: Option<&str>) -> EngineResult<RemoteFolder> {
    if item.kind != ItemKind::Folder || item.id.0.is_empty() || item.name.is_empty() {
        return Err(remote_error(RemoteFolderErrorKind::InvalidResponse));
    }
    Ok(RemoteFolder {
        id: item.id.0,
        name: item.name,
        parent_id: parent.map(str::to_owned),
    })
}

fn folder_error(error: CloudError) -> EngineError {
    remote_error(match error.kind {
        CloudErrorKind::AuthorizationRequired => RemoteFolderErrorKind::AuthorizationRequired,
        CloudErrorKind::PermissionDenied => RemoteFolderErrorKind::PermissionDenied,
        CloudErrorKind::NotFound => RemoteFolderErrorKind::NotFound,
        CloudErrorKind::Unavailable | CloudErrorKind::QuotaExceeded => {
            RemoteFolderErrorKind::Unavailable
        }
        _ => RemoteFolderErrorKind::InvalidResponse,
    })
}

impl Provider for CloudProvider {
    fn id(&self) -> &ProviderId {
        &self.id
    }

    fn sign_in(&self) -> Option<&dyn OAuthSignIn> {
        Some(self)
    }

    /// Neither service reserves identities; both refuse to create a second item with a name.
    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            reserved_ids: false,
            unique_names: true,
        }
    }

    fn observer(&self) -> Arc<dyn RemoteObserverProvider> {
        Arc::new(CloudObserverProvider {
            provider: self.id.clone(),
            service: self.service.clone(),
            ledgers: self.ledgers.clone(),
        })
    }

    fn observer_session(
        &self,
        account_id: &AccountId,
        session: &ProviderSessionHandle,
    ) -> Box<dyn AuthorizedSession> {
        Box::new(CloudSession {
            account_id: account_id.clone(),
            provider_id: self.id.clone(),
            token: session.access_token.clone(),
        })
    }

    fn remote_folder(
        &self,
        session: &ProviderSessionHandle,
        id: String,
    ) -> ProviderFuture<EngineResult<RemoteFolder>> {
        let (service, token) = (self.service(), session.access_token.clone());
        Box::pin(async move {
            let item = service
                .storage
                .item(&token, &RemoteId(id))
                .await
                .map_err(folder_error)?;
            folder(item, None)
        })
    }

    fn remote_folder_root(
        &self,
        session: &ProviderSessionHandle,
    ) -> ProviderFuture<EngineResult<RemoteFolder>> {
        let (service, token) = (self.service(), session.access_token.clone());
        Box::pin(async move {
            folder(
                service.storage.root(&token).await.map_err(folder_error)?,
                None,
            )
        })
    }

    fn list_remote_folders(
        &self,
        session: &ProviderSessionHandle,
        parent: String,
        page_token: Option<String>,
    ) -> ProviderFuture<EngineResult<RemoteFolderPage>> {
        let (service, token) = (self.service(), session.access_token.clone());
        Box::pin(async move {
            let id = RemoteId(parent);
            let (items, next_page_token) = service
                .storage
                .folders(&token, &id, page_token)
                .await
                .map_err(folder_error)?;
            Ok(RemoteFolderPage {
                folders: items
                    .into_iter()
                    .map(|item| folder(item, Some(&id.0)))
                    .collect::<EngineResult<_>>()?,
                next_page_token,
            })
        })
    }

    fn document_address(
        &self,
        session: &ProviderSessionHandle,
        id: RemoteId,
    ) -> ProviderFuture<EngineResult<String>> {
        let (service, token) = (self.service(), session.access_token.clone());
        Box::pin(async move {
            service
                .storage
                .document_address(&token, &id)
                .await
                .map_err(folder_error)
        })
    }

    fn set_transfer_limits(&self, download: Option<NonZeroU64>, upload: Option<NonZeroU64>) {
        self.service.http.bandwidth.download.set(download);
        self.service.http.bandwidth.upload.set(upload);
    }

    fn forget_account(&self, account: &AccountId) {
        self.ledgers.forget(account);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl OAuthSignIn for CloudProvider {
    fn default_client(&self) -> Option<OAuthClient> {
        self.service.app.as_ref().map(OAuthApp::client)
    }

    fn unavailable(&self) -> EngineErrorKind {
        EngineErrorKind::AuthorizationUnavailable
    }

    /// These services use public clients, so there is no credentials file to import.
    fn import_client(&self, _: PathBuf) -> ProviderFuture<EngineResult<OAuthClient>> {
        Box::pin(async { Err(EngineError::new(EngineErrorKind::InvalidOAuthCredentials)) })
    }

    fn redirect_uris(&self, client: &OAuthClient) -> Vec<String> {
        oauth_app(client)
            .map(|app| app.redirect_uris)
            .unwrap_or_default()
    }

    fn fixed_redirect_ports(&self) -> bool {
        self.service.authorization.fixed_ports
    }

    fn authorization_url(
        &self,
        client: &OAuthClient,
        redirect: &str,
        state: &str,
        code_challenge: &str,
    ) -> EngineResult<String> {
        let app = oauth_app(client).ok_or_else(|| EngineError::new(self.unavailable()))?;
        Ok(self
            .service
            .authorization
            .url(&app, redirect, state, code_challenge))
    }

    fn exchange(
        &self,
        client: &OAuthClient,
        code: String,
        redirect: String,
        verifier: String,
    ) -> ProviderFuture<EngineResult<ProviderTokens>> {
        let service = self.service();
        let app = oauth_app(client);
        Box::pin(async move {
            let app = app.ok_or_else(|| EngineError::new(EngineErrorKind::Internal))?;
            service
                .authorization
                .exchange(&service.http, &app, &code, &redirect, &verifier)
                .await
        })
    }
}
