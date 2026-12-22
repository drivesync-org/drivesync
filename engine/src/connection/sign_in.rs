//! Loopback consent context and provider-delegated exchange. No provider HTTP here.
use super::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::Notify,
};
const LIFETIME: Duration = Duration::from_secs(300);
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Pending,
    Finishing,
    Committing,
    Cancelled,
    Expired,
}
pub(super) struct Attempt {
    _ownership: tokio::sync::OwnedRwLockReadGuard<()>,
    listener: tokio::sync::Mutex<Option<TcpListener>>,
    phase: Mutex<Phase>,
    cancelled: Notify,
    state: String,
    verifier: String,
    redirect: String,
    account_id: Option<AccountId>,
    provider: Arc<dyn crate::providers::Provider>,
    client: OAuthClient,
    deadline: Instant,
}
fn failure(kind: EngineErrorKind) -> EngineError {
    EngineError::new(kind)
}
fn random() -> EngineResult<String> {
    let mut bytes = [0; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|_| failure(EngineErrorKind::Internal))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}
/// The browser sign-in of `provider`, if it is registered and offers one.
fn sign_in_provider(
    inner: &Inner,
    provider: &ProviderId,
) -> EngineResult<Arc<dyn crate::providers::Provider>> {
    inner
        .providers
        .get(provider)
        .filter(|provider| provider.sign_in().is_some())
        .ok_or_else(|| {
            failure(EngineErrorKind::Accounts(
                AccountsError::UnsupportedProvider,
            ))
        })
}
/// Binds the first usable redirect address, or None when there is no address at all. A fixed
/// port may be taken by another program, so the remaining addresses are tried in order.
async fn listen(
    addresses: impl Iterator<Item = reqwest::Url>,
    fixed: bool,
) -> EngineResult<Option<(TcpListener, reqwest::Url)>> {
    let mut found = false;
    for mut redirect in addresses {
        found = true;
        let host = if matches!(redirect.host_str(), Some("[::1]" | "::1")) {
            std::net::IpAddr::from(std::net::Ipv6Addr::LOCALHOST)
        } else {
            std::net::Ipv4Addr::LOCALHOST.into()
        };
        let port = if fixed {
            redirect.port_or_known_default().unwrap_or_default()
        } else {
            0
        };
        let Ok(listener) = TcpListener::bind((host, port)).await else {
            continue;
        };
        if !fixed {
            let port = listener
                .local_addr()
                .map_err(|_| failure(EngineErrorKind::Internal))?
                .port();
            redirect
                .set_port(Some(port))
                .map_err(|_| failure(EngineErrorKind::InvalidConfiguration))?;
        }
        return Ok(Some((listener, redirect)));
    }
    if found {
        Err(failure(EngineErrorKind::Internal))
    } else {
        Ok(None)
    }
}
impl Engine {
    /// Prepares a loopback attempt and browser URL. Does not open a browser,
    /// exchange codes or persist accounts. The attempt expires after five minutes.
    pub async fn begin_sign_in(
        &self,
        request: BeginSignInRequest,
    ) -> EngineResult<BeginSignInResult> {
        self.begin_with_client(request, None).await
    }
    /// Checks a selected credentials file without preparing consent or persisting secrets.
    /// Sign-in reads and validates it again before use.
    pub async fn validate_credentials(
        &self,
        provider: ProviderId,
        file: std::path::PathBuf,
    ) -> EngineResult<()> {
        self.imported_client(&provider, file).await.map(|_| ())
    }
    async fn imported_client(
        &self,
        provider: &ProviderId,
        file: std::path::PathBuf,
    ) -> EngineResult<OAuthClient> {
        let provider = sign_in_provider(&self.inner, provider)?;
        self.runtime()
            .spawn(async move {
                provider
                    .sign_in()
                    .expect("checked")
                    .import_client(file)
                    .await
            })
            .await
            .map_err(|_| failure(EngineErrorKind::Internal))?
    }
    /// Imports an explicitly selected credentials file and immediately prepares
    /// authorization. The file path and credentials never enter account metadata or
    /// diagnostics.
    pub async fn begin_sign_in_with_credentials(
        &self,
        request: BeginSignInRequest,
        file: std::path::PathBuf,
    ) -> EngineResult<BeginSignInResult> {
        let client = self.imported_client(&request.provider, file).await?;
        self.begin_with_client(request, Some(client)).await
    }
    async fn begin_with_client(
        &self,
        request: BeginSignInRequest,
        imported: Option<OAuthClient>,
    ) -> EngineResult<BeginSignInResult> {
        let owner = self.clone();
        self.runtime()
            .spawn(async move {
                let provider = sign_in_provider(&owner.inner, &request.provider)?;
                let sign_in = provider.sign_in().expect("checked");
                // Publish the attempt before disconnect can cancel account work.
                let account = request
                    .account_id
                    .as_ref()
                    .map(|id| owner.inner.ownership.account(id));
                let (_admission, gate) = match &account {
                    Some(account) => (Some(account.admission.lock().await), account.gate.clone()),
                    None => (None, owner.inner.ownership.unidentified.clone()),
                };
                let ownership = gate.read_owned().await;
                let client = match imported {
                    Some(client) => client,
                    None => {
                        let saved = if let Some(id) = &request.account_id {
                            owner.inner.accounts.oauth_client(id.clone()).await?
                        } else {
                            None
                        };
                        saved
                            .or_else(|| sign_in.default_client())
                            .ok_or_else(|| failure(sign_in.unavailable()))?
                    }
                };
                if let Some(id) = &request.account_id {
                    let account = owner
                        .inner
                        .accounts
                        .get(GetAccountRequest {
                            account_id: id.clone(),
                        })?
                        .account;
                    if account.provider != request.provider {
                        return Err(failure(EngineErrorKind::InvalidConfiguration));
                    }
                }
                let fixed = sign_in.fixed_redirect_ports();
                let registered = sign_in.redirect_uris(&client);
                let addresses = registered
                    .iter()
                    .filter_map(|value| reqwest::Url::parse(value).ok())
                    .filter(|url| {
                        url.scheme() == "http"
                            && matches!(
                                url.host_str(),
                                Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
                            )
                            && url.query().is_none()
                            && url.fragment().is_none()
                            && url.username().is_empty()
                            && url.password().is_none()
                    });
                let (listener, redirect) = listen(addresses, fixed)
                    .await?
                    .ok_or_else(|| failure(sign_in.unavailable()))?;
                let state = random()?;
                let verifier = random()?;
                let url = sign_in.authorization_url(
                    &client,
                    redirect.as_str(),
                    &state,
                    &URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())),
                )?;
                let id = SignInId(random()?);
                let attempt = Arc::new(Attempt {
                    _ownership: ownership,
                    listener: tokio::sync::Mutex::new(Some(listener)),
                    phase: Mutex::new(Phase::Pending),
                    cancelled: Notify::new(),
                    state,
                    verifier,
                    redirect: redirect.to_string(),
                    account_id: request.account_id,
                    provider: provider.clone(),
                    client,
                    deadline: Instant::now() + LIFETIME,
                });
                owner
                    .inner
                    .attempts
                    .lock()
                    .map_err(|_| failure(EngineErrorKind::Internal))?
                    .insert(id.clone(), attempt.clone());
                let weak = Arc::downgrade(&owner.inner);
                let expiring = Arc::downgrade(&attempt);
                let expires = id.clone();
                owner.runtime().spawn(async move {
                    tokio::time::sleep(LIFETIME).await;
                    if let (Some(inner), Some(attempt)) = (weak.upgrade(), expiring.upgrade()) {
                        if attempt.expire() {
                            inner
                                .attempts
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&expires);
                        }
                    }
                });
                Ok(BeginSignInResult {
                    connection_id: id,
                    authorization_url: url,
                })
            })
            .await
            .map_err(|_| failure(EngineErrorKind::Internal))?
    }
    /// Consumes one attempt. Dropping this future does not promise cancellation;
    /// callers must explicitly cancel when closing their connection view.
    pub async fn finish_sign_in(
        &self,
        request: FinishSignInRequest,
    ) -> EngineResult<FinishSignInResult> {
        let owner = self.clone();
        self.runtime()
            .spawn(async move {
                let attempt = owner
                    .inner
                    .attempts
                    .lock()
                    .map_err(|_| failure(EngineErrorKind::Internal))?
                    .get(&request.connection_id)
                    .cloned()
                    .ok_or_else(|| failure(EngineErrorKind::AttemptNotFound))?;
                {
                    let mut phase = attempt
                        .phase
                        .lock()
                        .map_err(|_| failure(EngineErrorKind::Internal))?;
                    match *phase {
                        Phase::Pending => *phase = Phase::Finishing,
                        Phase::Cancelled => return Err(failure(EngineErrorKind::Cancelled)),
                        Phase::Expired => return Err(failure(EngineErrorKind::TimedOut)),
                        _ => return Err(failure(EngineErrorKind::AlreadyInProgress)),
                    }
                }
                let outcome = owner.finish_attempt(&attempt).await;
                owner
                    .inner
                    .attempts
                    .lock()
                    .map_err(|_| failure(EngineErrorKind::Internal))?
                    .remove(&request.connection_id);
                outcome
            })
            .await
            .map_err(|_| failure(EngineErrorKind::Internal))?
    }
    async fn finish_attempt(&self, attempt: &Attempt) -> EngineResult<FinishSignInResult> {
        let exchange = async {
            let listener = attempt
                .listener
                .lock()
                .await
                .take()
                .ok_or_else(|| failure(EngineErrorKind::AlreadyInProgress))?;
            let code = callback(&listener, &attempt.redirect, &attempt.state).await?;
            attempt
                .provider
                .sign_in()
                .expect("checked")
                .exchange(
                    &attempt.client,
                    code,
                    attempt.redirect.clone(),
                    attempt.verifier.clone(),
                )
                .await
        };
        let notified = attempt.cancelled.notified();
        if *attempt
            .phase
            .lock()
            .map_err(|_| failure(EngineErrorKind::Internal))?
            == Phase::Cancelled
        {
            return Err(failure(EngineErrorKind::Cancelled));
        }
        let tokens = tokio::select! {
            biased;
            _ = notified => return Err(failure(if *attempt.phase.lock().map_err(|_| failure(EngineErrorKind::Internal))? == Phase::Expired { EngineErrorKind::TimedOut } else { EngineErrorKind::Cancelled })),
            _ = tokio::time::sleep_until(attempt.deadline.into()) => return Err(failure(EngineErrorKind::TimedOut)),
            result = exchange => result?,
        };
        {
            let mut phase = attempt
                .phase
                .lock()
                .map_err(|_| failure(EngineErrorKind::Internal))?;
            match *phase {
                Phase::Cancelled => return Err(failure(EngineErrorKind::Cancelled)),
                Phase::Expired => return Err(failure(EngineErrorKind::TimedOut)),
                _ => *phase = Phase::Committing,
            }
        }
        if attempt.account_id.is_none() && tokens.refresh_token.is_none() {
            return Err(failure(EngineErrorKind::AuthorizationDenied));
        }
        let authorization = ProviderAuthorizationHandle::new(
            attempt.provider.id().clone(),
            tokens,
            Some(attempt.client.clone()),
        );
        if let Some(id) = &attempt.account_id {
            let result = self
                .inner
                .accounts
                .update_authorization(UpdateAuthorizationRequest {
                    account_id: id.clone(),
                    authorization,
                })
                .await?;
            self.inner.views.register(&result.account);
            Ok(FinishSignInResult {
                account: result.account,
                created: false,
            })
        } else {
            let result = self
                .inner
                .accounts
                .add(AddAccountRequest {
                    provider: attempt.provider.id().clone(),
                    request_id: None,
                    authorization,
                })
                .await?;
            self.inner.views.register(&result.account);
            Ok(FinishSignInResult {
                account: result.account,
                created: result.created,
            })
        }
    }
    /// Cancels a pending attempt. Once secure persistence starts, returns false
    /// and lets the original finish call report its eventual durable result.
    pub fn cancel_sign_in(&self, request: CancelSignInRequest) -> CancelSignInResult {
        let mut entries = self
            .inner
            .attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(attempt) = entries.get(&request.connection_id) else {
            return CancelSignInResult { cancelled: false };
        };
        let cancelled = attempt.cancel();
        if cancelled {
            entries.remove(&request.connection_id);
        }
        CancelSignInResult { cancelled }
    }
}
/// A bounded, GET-only HTTP callback parser. Invalid traffic receives an error
/// but does not consume the OAuth attempt or reach a provider operation.
async fn callback(listener: &TcpListener, redirect: &str, state: &str) -> EngineResult<String> {
    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|_| failure(EngineErrorKind::InvalidCallback))?;
        let read = async {
            let mut bytes = Vec::new();
            let mut buffer = [0; 1024];
            while bytes.len() <= 8192 && !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                let size = stream.read(&mut buffer).await.ok()?;
                if size == 0 {
                    return None;
                }
                bytes.extend_from_slice(&buffer[..size]);
            }
            if bytes.len() > 8192 {
                return None;
            }
            let text = std::str::from_utf8(&bytes).ok()?;
            let mut words = text.lines().next()?.split_whitespace();
            if words.next()? != "GET" {
                return None;
            }
            let target = words.next()?;
            if words.next()? != "HTTP/1.1"
                || words.next().is_some()
                || !target.starts_with('/')
                || target.starts_with("//")
            {
                return None;
            }
            let base = reqwest::Url::parse(redirect).ok()?;
            let url = base.join(target).ok()?;
            if url.origin() != base.origin()
                || url.path() != base.path()
                || url.fragment().is_some()
            {
                return None;
            }
            let values: Vec<_> = url.query_pairs().collect();
            let one = |key: &str| {
                let mut matches = values.iter().filter(|(k, _)| k == key);
                let value = matches.next()?.1.to_string();
                if matches.next().is_some() {
                    None
                } else {
                    Some(value)
                }
            };
            if one("state")?.as_str() != state {
                return None;
            }
            let codes = values.iter().filter(|(k, _)| k == "code").count();
            let errors = values.iter().filter(|(k, _)| k == "error").count();
            if codes == 1 && errors == 0 {
                let code = one("code")?;
                if code.is_empty() {
                    None
                } else {
                    Some(Ok(code))
                }
            } else if errors == 1 && codes == 0 {
                Some(Err(failure(
                    if one("error")?.as_str() == "client_user_mismatch" {
                        EngineErrorKind::OAuthAccountMismatch
                    } else {
                        EngineErrorKind::AuthorizationDenied
                    },
                )))
            } else {
                None
            }
        };
        let result = tokio::time::timeout(Duration::from_secs(5), read)
            .await
            .ok()
            .flatten();
        let response = if result.is_some() {
            // This link only activates the application; OAuth stays on loopback.
            let scheme = match option_env!("DRIVESYNC_APP_ID") {
                Some("com.rtosta.DriveSync") => "drivesync",
                _ => "drivesync-devel",
            };
            let body = include_str!("return_to_app.html").replace("{{scheme}}", scheme);
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\nConnection: close\r\n\r\n{}",
                body.len(), body
            )
        } else {
            "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
        };
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            stream.write_all(response.as_bytes()),
        )
        .await;
        if let Some(result) = result {
            return result;
        }
    }
}

impl Inner {
    pub(super) fn cancel_reauthorization(&self, id: &AccountId) {
        self.attempts
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .retain(|_, attempt| attempt.account_id.as_ref() != Some(id) || !attempt.cancel());
    }
}

impl Attempt {
    fn cancel(&self) -> bool {
        let mut phase = self.phase.lock().unwrap_or_else(|e| e.into_inner());
        if *phase == Phase::Committing {
            return false;
        }
        *phase = Phase::Cancelled;
        self.cancelled.notify_one();
        if let Ok(mut listener) = self.listener.try_lock() {
            listener.take();
        }
        true
    }

    /// Expire the same production state transition used by deterministic tests.
    pub(super) fn expire(&self) -> bool {
        let mut phase = self.phase.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*phase, Phase::Committing | Phase::Cancelled) {
            return false;
        }
        *phase = Phase::Expired;
        self.cancelled.notify_one();
        if let Ok(mut listener) = self.listener.try_lock() {
            listener.take();
        }
        true
    }
    #[cfg(test)]
    pub(super) fn finishing(&self) -> bool {
        *self.phase.lock().unwrap() == Phase::Finishing
    }
}
