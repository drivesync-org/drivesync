//! Google Drive as an Engine [`Provider`].
use super::{
    folders,
    observation::{GoogleObserverProvider, GoogleObserverSession},
    GoogleDriveClient, GoogleOAuthConfig, GoogleSession, GoogleTokenResponse,
};
use crate::{
    accounts::{OAuthClient, ProviderAuthorizationHandle, ProviderSessionHandle, ProviderTokens},
    detectors::observation::remote::interfaces::{AuthorizedSession, RemoteObserverProvider},
    models::{AccountId, ProviderId},
    providers::{
        contract::ProviderFuture, ConnectionMethod, ContentStrategy, FolderAddress, OAuthSignIn,
        Provider, ProviderCapabilities, RegisteredProvider,
    },
    EngineError, EngineErrorKind, EngineResult, RemoteFolder, RemoteFolderPage,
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
        connection_method: ConnectionMethod::Browser,
        personal_credentials: true,
        folder_address: FolderAddress::Identity("https://drive.google.com/drive/folders/"),
    }
}

/// Google Drive requests share one client, its connection pool and its transfer limits.
pub(crate) struct GoogleProvider {
    id: ProviderId,
    client: GoogleDriveClient,
    /// The application's OAuth client, used by accounts that saved none of their own.
    oauth: Option<GoogleOAuthConfig>,
    /// An OAuth file was configured but could not be read.
    invalid_oauth: bool,
}

impl GoogleProvider {
    pub(crate) fn new(client: GoogleDriveClient, oauth: Option<GoogleOAuthConfig>) -> Self {
        Self {
            id: ProviderId(ID.into()),
            client,
            oauth,
            invalid_oauth: false,
        }
    }

    /// Reads the application's OAuth client from `file`, requesting Drive access. A file
    /// that cannot be read leaves sign-in unavailable without affecting existing accounts.
    pub(crate) async fn open(client: GoogleDriveClient, file: Option<std::path::PathBuf>) -> Self {
        let Some(path) = file else {
            return Self::new(client, None);
        };
        let oauth = client
            .load_google_config(super::GoogleConfigSources {
                oauth_file_env: Some(path.to_string_lossy().into_owned()),
                ..Default::default()
            })
            .await
            .ok()
            .map(|mut config| {
                config.scopes = SCOPES.iter().map(|scope| (*scope).into()).collect();
                config
            });
        Self {
            invalid_oauth: oauth.is_none(),
            ..Self::new(client, oauth)
        }
    }

    /// The shared client, for Google specialists compiled inside other Engine modules.
    pub(crate) fn client(&self) -> &GoogleDriveClient {
        &self.client
    }

    /// The application's OAuth client, if one was configured and readable.
    pub(crate) fn oauth(&self) -> Option<&GoogleOAuthConfig> {
        self.oauth.as_ref()
    }
}

/// Scopes requested by the application's OAuth client.
const SCOPES: [&str; 4] = [
    "openid",
    "email",
    "profile",
    "https://www.googleapis.com/auth/drive",
];

impl Provider for GoogleProvider {
    fn id(&self) -> &ProviderId {
        &self.id
    }

    fn sign_in(&self) -> Option<&dyn OAuthSignIn> {
        Some(self)
    }

    /// Drive reserves identities with `files.generateIds` and accepts equal names in one
    /// folder.
    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            reserved_ids: true,
            unique_names: false,
        }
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

impl OAuthSignIn for GoogleProvider {
    fn default_client(&self) -> Option<OAuthClient> {
        self.oauth.as_ref().map(oauth_client)
    }

    fn unavailable(&self) -> EngineErrorKind {
        if self.invalid_oauth {
            EngineErrorKind::InvalidOAuthCredentials
        } else {
            EngineErrorKind::AuthorizationUnavailable
        }
    }

    fn import_client(&self, file: std::path::PathBuf) -> ProviderFuture<EngineResult<OAuthClient>> {
        let client = self.client.clone();
        Box::pin(async move {
            client
                .import_desktop_config(file)
                .await
                .map(|config| oauth_client(&config))
                .map_err(|_| EngineError::new(EngineErrorKind::InvalidOAuthCredentials))
        })
    }

    fn redirect_uris(&self, client: &OAuthClient) -> Vec<String> {
        oauth_config(client)
            .map(|config| config.redirect_uris)
            .unwrap_or_default()
    }

    fn authorization_url(
        &self,
        client: &OAuthClient,
        redirect: &str,
        state: &str,
        code_challenge: &str,
    ) -> EngineResult<String> {
        let config = oauth_config(client).ok_or_else(|| EngineError::new(self.unavailable()))?;
        self.client
            .authorization_request(
                &config,
                super::GoogleAuthorizationRequest {
                    redirect_uri: redirect.into(),
                    state: state.into(),
                    code_challenge: code_challenge.into(),
                    code_challenge_method: "S256".into(),
                    scopes: config.scopes.clone(),
                    access_type: Some("offline".into()),
                    prompt: Some("consent select_account".into()),
                    ..Default::default()
                },
            )
            .map(|url| url.url)
            .map_err(sign_in_error)
    }

    fn exchange(
        &self,
        client: &OAuthClient,
        code: String,
        redirect: String,
        verifier: String,
    ) -> ProviderFuture<EngineResult<ProviderTokens>> {
        let http = self.client.clone();
        let config = oauth_config(client);
        Box::pin(async move {
            let config = config.ok_or_else(|| EngineError::new(EngineErrorKind::Internal))?;
            let granted = http
                .exchange_authorization_code(&config, &code, &redirect, &verifier)
                .await
                .map_err(sign_in_error)?;
            if !config
                .scopes
                .iter()
                .all(|required| scope_granted(granted.scope.as_deref(), required))
            {
                return Err(EngineError::new(EngineErrorKind::AuthorizationDenied));
            }
            Ok(tokens(granted))
        })
    }
}

/// Whether a token response grants `required`. A response without a scope list grants
/// what was requested; Google may name the identity scopes by their full address.
fn scope_granted(granted: Option<&str>, required: &str) -> bool {
    granted.is_none_or(|scope| {
        scope.split_whitespace().any(|s| {
            s == required
                || matches!(
                    (required, s),
                    ("email", "https://www.googleapis.com/auth/userinfo.email")
                        | (
                            "profile",
                            "https://www.googleapis.com/auth/userinfo.profile"
                        )
                )
        })
    })
}

fn sign_in_error(error: super::GoogleApiFailure) -> EngineError {
    use super::GoogleApiError as G;
    let kind = match error.kind {
        G::InvalidGrant
        | G::AuthenticationRequired
        | G::PermissionDenied
        | G::ReauthorizationRequired => EngineErrorKind::AuthorizationDenied,
        _ => EngineErrorKind::ProviderUnavailable,
    };
    let mut value = EngineError::new(kind);
    value.retryable = error.retryable;
    value
}

/// Google's token response as provider-neutral account tokens.
pub(crate) fn tokens(value: GoogleTokenResponse) -> ProviderTokens {
    ProviderTokens {
        access_token: value.access_token,
        token_type: value.token_type,
        expires_in: value.expires_in,
        refresh_token: value.refresh_token,
    }
}

/// A Google OAuth client as stored with an account's credentials.
pub(crate) fn oauth_client(config: &GoogleOAuthConfig) -> OAuthClient {
    OAuthClient(serde_json::to_value(config).expect("OAuth configuration serializes"))
}

/// The Google OAuth client stored with an account's credentials.
pub(crate) fn oauth_config(client: &OAuthClient) -> Option<GoogleOAuthConfig> {
    serde_json::from_value(client.0.clone()).ok()
}

impl ProviderAuthorizationHandle {
    /// Consumes the technical result obtained through Google's provider API.
    /// Does not perform consent, code exchange or any network request.
    pub fn google(tokens: GoogleTokenResponse) -> Self {
        Self::new(ProviderId(ID.into()), self::tokens(tokens), None)
    }
}

impl ProviderSessionHandle {
    /// The Google session of this account, without exposing its access token.
    pub fn google(&self) -> GoogleSession {
        let mut session = GoogleSession::new(self.account_id.0.clone(), self.access_token.clone());
        session.expires_at = Some(self.expires_at);
        session
    }
}
