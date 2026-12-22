//! Browser authorization of public clients: OAuth 2.0 with PKCE and no client secret.
use super::{http::Http, CloudError, CloudErrorKind as E, CloudResult};
use crate::{
    accounts::{OAuthClient, ProviderTokens},
    EngineError, EngineErrorKind, EngineResult,
};
use reqwest::{header, Method, Url};
use serde::{Deserialize, Serialize};

/// The application registered with a service, stored with each account it authorized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OAuthApp {
    pub client_id: String,
    pub redirect_uris: Vec<String>,
}

/// The application an account was authorized with.
pub(crate) fn oauth_app(client: &OAuthClient) -> Option<OAuthApp> {
    serde_json::from_value(client.0.clone())
        .ok()
        .filter(|app: &OAuthApp| !app.client_id.is_empty())
}

impl OAuthApp {
    pub(crate) fn client(&self) -> OAuthClient {
        OAuthClient(serde_json::to_value(self).expect("OAuth application serializes"))
    }
}

/// How one service authorizes its applications.
#[derive(Debug, Clone)]
pub(crate) struct Authorization {
    pub consent: Url,
    pub token: Url,
    pub scopes: &'static [&'static str],
    /// Parameters of the consent address beyond those of the standard.
    pub parameters: &'static [(&'static str, &'static str)],
    /// Whether the service compares the port of a loopback redirect address.
    pub fixed_ports: bool,
}

#[derive(Deserialize)]
struct Granted {
    access_token: String,
    #[serde(default)]
    token_type: String,
    #[serde(default)]
    expires_in: u64,
    refresh_token: Option<String>,
    scope: Option<String>,
}

impl Authorization {
    pub(crate) fn url(
        &self,
        app: &OAuthApp,
        redirect: &str,
        state: &str,
        code_challenge: &str,
    ) -> String {
        let mut url = self.consent.clone();
        url.query_pairs_mut()
            .append_pair("client_id", &app.client_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", redirect)
            .append_pair("scope", &self.scopes.join(" "))
            .append_pair("state", state)
            .append_pair("code_challenge", code_challenge)
            .append_pair("code_challenge_method", "S256")
            .extend_pairs(self.parameters);
        url.into()
    }

    /// Exchanges a consent code, failing unless every requested scope was granted.
    pub(crate) async fn exchange(
        &self,
        http: &Http,
        app: &OAuthApp,
        code: &str,
        redirect: &str,
        verifier: &str,
    ) -> EngineResult<ProviderTokens> {
        let granted = self
            .grant(
                http,
                &[
                    ("grant_type", "authorization_code"),
                    ("client_id", &app.client_id),
                    ("code", code),
                    ("redirect_uri", redirect),
                    ("code_verifier", verifier),
                ],
            )
            .await
            .map_err(|failure| {
                let mut error = EngineError::new(match failure.kind {
                    E::AuthorizationRequired => EngineErrorKind::AuthorizationDenied,
                    _ => EngineErrorKind::ProviderUnavailable,
                });
                error.retryable = failure.retryable();
                error
            })?;
        // OneDrive reports scopes by their full address and leaves offline access implicit.
        let missing = granted.scope.as_deref().is_some_and(|scopes| {
            self.scopes.iter().any(|required| {
                *required != "offline_access"
                    && !scopes.split_whitespace().any(|scope| {
                        scope
                            .rsplit('/')
                            .next()
                            .is_some_and(|name| name.eq_ignore_ascii_case(required))
                    })
            })
        });
        if missing {
            return Err(EngineError::new(EngineErrorKind::AuthorizationDenied));
        }
        Ok(tokens(granted))
    }

    pub(crate) async fn refresh(
        &self,
        http: &Http,
        app: &OAuthApp,
        refresh_token: &str,
    ) -> CloudResult<ProviderTokens> {
        self.grant(
            http,
            &[
                ("grant_type", "refresh_token"),
                ("client_id", &app.client_id),
                ("refresh_token", refresh_token),
            ],
        )
        .await
        .map(tokens)
    }

    async fn grant(&self, http: &Http, form: &[(&str, &str)]) -> CloudResult<Granted> {
        let body = Url::parse_with_params("http://form/", form)
            .ok()
            .and_then(|url| url.query().map(str::to_owned))
            .ok_or_else(|| CloudError::new(E::InvalidRequest))?;
        let request = http
            .request(Method::POST, self.token.clone())?
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body);
        let answer = http.send(request).await?;
        if !answer.success() {
            return Err(answer.failure(
                match answer.status {
                    400 | 401 | 403 => E::AuthorizationRequired,
                    _ => E::Unavailable,
                },
                None,
            ));
        }
        serde_json::from_slice(&answer.body)
            .ok()
            .filter(|granted: &Granted| !granted.access_token.is_empty())
            .ok_or_else(|| answer.failure(E::InvalidResponse, None))
    }
}

fn tokens(granted: Granted) -> ProviderTokens {
    ProviderTokens {
        access_token: granted.access_token,
        token_type: granted.token_type,
        expires_in: granted.expires_in,
        refresh_token: granted.refresh_token,
    }
}
