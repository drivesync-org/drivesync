//! Bounded HTTP transport shared by the cloud services.
//!
//! One request per call: no redirects, cookies or proxy discovery, so credentials only reach
//! the selected address. Only a request refused because the service is busy is sent again, so a
//! caller always knows that at most one had an effect.
use super::{CloudError, CloudErrorKind as E, CloudResult};
use crate::providers::bandwidth::Bandwidth;
use reqwest::{header, redirect::Policy, Client, Method, RequestBuilder, Response, Url};
use std::{hash::BuildHasher, sync::Arc, time::Duration};

/// Longest wait for metadata, for response headers, and between two blocks of content.
const TIMEOUT: Duration = Duration::from_secs(30);
/// Slowest upload still waited for, in bytes per second.
const SLOWEST_UPLOAD: u64 = 32 * 1024;
const MAX_BODY: usize = 16 * 1024 * 1024;

/// Failure of the transport itself, without the address or the cause, which may be private.
fn unreachable() -> CloudError {
    CloudError::new(E::Unavailable)
}

#[derive(Clone)]
pub(crate) struct Http {
    client: Option<Client>,
    pub bandwidth: Arc<Bandwidth>,
}

impl Default for Http {
    fn default() -> Self {
        Self {
            client: Client::builder()
                .redirect(Policy::none())
                .no_proxy()
                .build()
                .ok(),
            bandwidth: Arc::default(),
        }
    }
}

/// A complete response, whatever its status.
pub(crate) struct Answer {
    pub status: u16,
    retry_after: Option<u64>,
    pub body: Vec<u8>,
}

impl Answer {
    pub(crate) fn success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub(crate) fn json(&self) -> CloudResult<serde_json::Value> {
        serde_json::from_slice(&self.body).map_err(|_| self.failure(E::InvalidResponse, None))
    }

    /// A failure described by this response. `reason` is dropped unless it is a plain code.
    pub(crate) fn failure(&self, kind: E, reason: Option<&str>) -> CloudError {
        CloudError {
            kind,
            status: Some(self.status),
            reason: reason
                .filter(|code| {
                    (1..=100).contains(&code.len())
                        && code
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"_-./".contains(&b))
                })
                .map(str::to_owned),
            retry_after_seconds: self.retry_after,
        }
    }
}

/// Too many requests, or in Dropbox another write in the same account. Nothing was applied.
const BUSY: u16 = 429;
/// Pauses before a refused request is sent again. They double up to the longest one, after
/// which the refusal is returned. A service that asks for more is not waited for here.
const FIRST_PAUSE: Duration = Duration::from_millis(100);
const LONGEST_PAUSE: Duration = Duration::from_secs(4);

impl Http {
    /// A request without credentials.
    pub(crate) fn request(&self, method: Method, url: Url) -> CloudResult<RequestBuilder> {
        Ok(self
            .client
            .as_ref()
            .ok_or_else(unreachable)?
            .request(method, url))
    }

    pub(crate) fn authorized(
        &self,
        method: Method,
        url: Url,
        token: &str,
    ) -> CloudResult<RequestBuilder> {
        let missing = || CloudError::new(E::AuthorizationRequired);
        if token.is_empty() {
            return Err(missing());
        }
        let mut value =
            header::HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| missing())?;
        value.set_sensitive(true);
        Ok(self
            .request(method, url)?
            .header(header::AUTHORIZATION, value))
    }

    /// Sends a request and reads its bounded answer.
    pub(crate) async fn send(&self, request: RequestBuilder) -> CloudResult<Answer> {
        self.send_within(request, TIMEOUT).await
    }

    /// Sends one part of a file at the configured upload rate.
    pub(crate) async fn upload(
        &self,
        request: RequestBuilder,
        bytes: Vec<u8>,
    ) -> CloudResult<Answer> {
        self.bandwidth.upload.take(bytes.len()).await;
        // Without this, an empty body is sent without its length, which Graph refuses.
        let request = request.header(header::CONTENT_LENGTH, bytes.len());
        let sending = Duration::from_secs(bytes.len() as u64 / SLOWEST_UPLOAD);
        self.send_within(request.body(bytes), TIMEOUT + sending)
            .await
    }

    async fn send_within(&self, request: RequestBuilder, timeout: Duration) -> CloudResult<Answer> {
        let mut request = request.timeout(timeout);
        let mut pause = FIRST_PAUSE;
        loop {
            let again = request.try_clone();
            let response = request.send().await.map_err(|_| unreachable())?;
            let answer = Self::answer(response).await?;
            let asked = Duration::from_secs(answer.retry_after.unwrap_or(0));
            let Some(next) = again.filter(|_| {
                answer.status == BUSY && pause <= LONGEST_PAUSE && asked <= LONGEST_PAUSE
            }) else {
                return Ok(answer);
            };
            // Requests refused together must not come back together.
            let random = std::hash::RandomState::new().hash_one(());
            let spread = pause.mul_f64(0.5 + (random % 1024) as f64 / 2048.0);
            tokio::time::sleep(asked.max(spread)).await;
            pause *= 2;
            request = next;
        }
    }

    async fn answer(mut response: Response) -> CloudResult<Answer> {
        let mut answer = Answer {
            status: response.status().as_u16(),
            retry_after: response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.trim().parse().ok()),
            body: Vec::new(),
        };
        while let Some(bytes) = response.chunk().await.map_err(|_| unreachable())? {
            if answer.body.len() + bytes.len() > MAX_BODY {
                return Err(answer.failure(E::InvalidResponse, None));
            }
            answer.body.extend_from_slice(&bytes);
        }
        Ok(answer)
    }

    /// Starts reading file content from the offset `from`. An answer without content is
    /// returned whole, together with the address it redirects to.
    pub(crate) async fn download(
        &self,
        mut request: RequestBuilder,
        from: u64,
    ) -> CloudResult<Download> {
        if from > 0 {
            request = request.header(header::RANGE, format!("bytes={from}-"));
        }
        let response = tokio::time::timeout(TIMEOUT, request.send())
            .await
            .map_err(|_| unreachable())?
            .map_err(|_| unreachable())?;
        let start = match response.status() {
            reqwest::StatusCode::OK => Some(0),
            reqwest::StatusCode::PARTIAL_CONTENT if from > 0 => {
                let range = response.headers().get(header::CONTENT_RANGE);
                let prefix = format!("bytes {from}-");
                if !range
                    .and_then(|value| value.to_str().ok())
                    .is_some_and(|value| value.starts_with(&prefix))
                {
                    return Err(CloudError::new(E::InvalidResponse));
                }
                Some(from)
            }
            _ => None,
        };
        if let Some(start) = start {
            return Ok(Download::Content(ByteStream {
                start,
                expected: response.content_length(),
                received: 0,
                response: Some(response),
                bandwidth: self.bandwidth.clone(),
            }));
        }
        let location = response
            .headers()
            .get(header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| Url::parse(value).ok());
        let answer = tokio::time::timeout(TIMEOUT, Self::answer(response))
            .await
            .map_err(|_| unreachable())??;
        Ok(Download::Other(answer, location))
    }
}

pub(crate) enum Download {
    Content(ByteStream),
    Other(Answer, Option<Url>),
}

/// Incremental file content. A connection that ends early is a failure, never the end.
pub(crate) struct ByteStream {
    start: u64,
    response: Option<Response>,
    expected: Option<u64>,
    received: u64,
    bandwidth: Arc<Bandwidth>,
}

impl ByteStream {
    /// Offset in the file of the first byte of this answer.
    pub(crate) fn start(&self) -> u64 {
        self.start
    }
    pub(crate) async fn next_chunk(&mut self) -> CloudResult<Option<Vec<u8>>> {
        let Some(response) = self.response.as_mut() else {
            return Err(unreachable());
        };
        match tokio::time::timeout(TIMEOUT, response.chunk()).await {
            Ok(Ok(Some(bytes))) => {
                self.received += bytes.len() as u64;
                // Not reading meanwhile lets TCP flow control slow the sender.
                self.bandwidth.download.take(bytes.len()).await;
                Ok(Some(bytes.to_vec()))
            }
            Ok(Ok(None)) if self.expected.is_none_or(|size| size == self.received) => Ok(None),
            _ => {
                self.response = None;
                Err(unreachable())
            }
        }
    }
}

/// `base` followed by percent-encoded path segments.
pub(crate) fn address(base: &Url, segments: &[&str]) -> Url {
    let mut url = base.clone();
    if let Ok(mut path) = url.path_segments_mut() {
        path.pop_if_empty().extend(segments);
    }
    url
}
