//! Opt-in capture of requests into redacted NDJSON cassettes for replay.
//!
//! Capture is off unless the configuration sets `capture = true`, and even then
//! it records only requests that carry `x-baukit-capture: 1`. [`CaptureLayer::from_config`]
//! refuses to build a layer with capture on in [`Environment::Production`].
//! While a captured request runs, egress calls and enqueued jobs land in the
//! same cassette through [`baukit_core::capture`].
//!
//! Add the layer to the router before [`finalize`](crate::finalize), so the
//! body limit and request id apply first:
//!
//! ```no_run
//! use axum::{Router, routing::get};
//! use baukit_config::Environment;
//! use baukit_http::{HttpOptions, capture::{CaptureConfig, CaptureLayer}, finalize};
//!
//! # fn build(config: CaptureConfig) -> Result<Router, Box<dyn std::error::Error>> {
//! let mut router = Router::new().route("/", get(|| async { "ok" }));
//! if let Some(capture) = CaptureLayer::from_config(&config, Environment::Testing)? {
//!     router = router.layer(capture);
//! }
//! Ok(finalize(router, HttpOptions::default()))
//! # }
//! ```

mod redact;
mod store;

use std::{
    convert::Infallible,
    future::Future,
    path::PathBuf,
    pin::Pin,
    task::{Context, Poll},
};

use axum::{
    body::{Body, to_bytes},
    extract::Request,
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use baukit_config::{Environment, Secret};
use baukit_core::{
    capture::{
        CAPTURE_HEADER, CASSETTE_FORMAT, Cassette, CassetteEntry, CassetteHeader, Exchange,
        JobSnapshot, RawExchange, Recording, RecordingHandle,
    },
    clock::{Clock as _, SystemClock},
};
use serde::Deserialize;
use tower::{Layer, Service};

use crate::{ApiError, RequestId};

pub use redact::{ALWAYS_SECRET_HEADERS, KEYED_HASH_PREFIX, REDACTED, Redactor, normalize_field};
pub use store::{CASSETTE_RETENTION, CassetteStore, CassetteStoreError, PURGE_INTERVAL, file_stem};

/// The shortest redaction key the layer accepts, in bytes.
pub const MIN_KEY_BYTES: usize = 32;

/// The largest request or response body a cassette keeps by default.
pub const DEFAULT_MAX_BODY_BYTES: usize = 1024 * 1024;

const CAPTURE_REQUESTED: &[u8] = b"1";
const BAUKIT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The `[replay]` configuration section.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureConfig {
    /// Records requests that carry `x-baukit-capture: 1`. Off by default.
    #[serde(default)]
    pub capture: bool,
    /// Where cassettes live. The layer creates it with mode 0700.
    #[serde(default = "default_directory")]
    pub directory: PathBuf,
    /// The key for the keyed hashes, at least [`MIN_KEY_BYTES`] long.
    #[serde(default)]
    pub key: Option<Secret<String>>,
    /// Header names to redact besides [`ALWAYS_SECRET_HEADERS`].
    #[serde(default)]
    pub secret_headers: Vec<String>,
    /// JSON field names whose values a cassette keeps only as keyed hashes.
    #[serde(default)]
    pub redact_fields: Vec<String>,
    /// The largest body a cassette keeps; a larger captured request fails with `413`.
    #[serde(default = "default_max_body_bytes")]
    pub max_body_bytes: usize,
}

fn default_directory() -> PathBuf {
    PathBuf::from("cassettes")
}

const fn default_max_body_bytes() -> usize {
    DEFAULT_MAX_BODY_BYTES
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            capture: false,
            directory: default_directory(),
            key: None,
            secret_headers: Vec::new(),
            redact_fields: Vec::new(),
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        }
    }
}

impl CaptureConfig {
    /// The redactor this configuration describes.
    ///
    /// # Errors
    ///
    /// Returns [`CaptureError::MissingKey`] when no key of at least [`MIN_KEY_BYTES`] is set.
    pub fn redactor(&self) -> Result<Redactor, CaptureError> {
        let key = self
            .key
            .as_ref()
            .map(Secret::expose)
            .filter(|key| key.len() >= MIN_KEY_BYTES)
            .ok_or(CaptureError::MissingKey)?;
        Ok(Redactor::new(
            key.as_bytes(),
            self.secret_headers.iter().map(String::as_str),
            self.redact_fields.iter().map(String::as_str),
        ))
    }
}

/// Why capture could not start.
#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    /// Capture is on in production, where it must never record traffic.
    #[error("replay.capture is on in production; capture runs only outside production")]
    Production,
    /// No redaction key of at least [`MIN_KEY_BYTES`] bytes is configured.
    #[error("replay.key must be set to at least {MIN_KEY_BYTES} bytes when capture is on")]
    MissingKey,
    /// The cassette directory is not usable.
    #[error(transparent)]
    Store(#[from] CassetteStoreError),
}

/// Records captured requests into cassettes. See the [module docs](self).
#[derive(Clone, Debug)]
pub struct CaptureLayer {
    redactor: Redactor,
    store: CassetteStore,
    max_body_bytes: usize,
}

impl CaptureLayer {
    /// Builds the layer, or `None` when capture is off.
    ///
    /// Opens the cassette directory and purges cassettes older than
    /// [`CASSETTE_RETENTION`]; later writes purge again once a day.
    ///
    /// # Errors
    ///
    /// Returns [`CaptureError::Production`] when capture is on in production,
    /// [`CaptureError::MissingKey`] without a usable key, and
    /// [`CaptureError::Store`] when the directory is not usable.
    pub fn from_config(
        config: &CaptureConfig,
        environment: Environment,
    ) -> Result<Option<Self>, CaptureError> {
        if !config.capture {
            return Ok(None);
        }
        if environment == Environment::Production {
            return Err(CaptureError::Production);
        }
        let redactor = config.redactor()?;
        let store = CassetteStore::open(&config.directory, SystemClock.now())?;
        Ok(Some(Self {
            redactor,
            store,
            max_body_bytes: config.max_body_bytes,
        }))
    }

    /// The cassette store this layer writes to.
    #[must_use]
    pub const fn store(&self) -> &CassetteStore {
        &self.store
    }

    /// The redactor this layer uses.
    #[must_use]
    pub const fn redactor(&self) -> &Redactor {
        &self.redactor
    }

    /// Deletes every cassette recorded for `subject` and returns how many.
    ///
    /// Cassettes store only the keyed hash of the subject, so this hashes
    /// `subject` with the layer's key before it matches.
    ///
    /// # Errors
    ///
    /// Returns [`CassetteStoreError::Io`] when the directory or a cassette
    /// cannot be read, or a file cannot be deleted.
    pub fn erase_subject(&self, subject: &str) -> Result<usize, CassetteStoreError> {
        self.store
            .erase_subject(&self.redactor.keyed_hash(subject.as_bytes()))
    }
}

impl<S> Layer<S> for CaptureLayer {
    type Service = Capture<S>;

    fn layer(&self, inner: S) -> Self::Service {
        Capture {
            inner,
            layer: self.clone(),
        }
    }
}

/// The service produced by [`CaptureLayer`].
#[derive(Clone, Debug)]
pub struct Capture<S> {
    inner: S,
    layer: CaptureLayer,
}

impl<S> Service<Request> for Capture<S>
where
    S: Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    type Response = Response;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Response, Infallible>> + Send>>;

    fn poll_ready(&mut self, context: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(context)
    }

    fn call(&mut self, request: Request) -> Self::Future {
        let ready = self.inner.clone();
        let mut inner = std::mem::replace(&mut self.inner, ready);
        if !wants_capture(request.headers()) {
            return Box::pin(inner.call(request));
        }
        let layer = self.layer.clone();
        Box::pin(async move { Ok(layer.record(inner, request).await) })
    }
}

fn wants_capture(headers: &HeaderMap) -> bool {
    headers
        .get(CAPTURE_HEADER)
        .is_some_and(|value| value.as_bytes() == CAPTURE_REQUESTED)
}

struct InboundRequest {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl CaptureLayer {
    async fn record<S>(&self, mut inner: S, request: Request) -> Response
    where
        S: Service<Request, Response = Response, Error = Infallible>,
    {
        let recorded_at = SystemClock.now();
        let started = SystemClock.instant();
        let request_id = request
            .extensions()
            .get::<RequestId>()
            .and_then(|id| file_stem(id.as_str()).map(str::to_owned))
            .unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
        let (parts, body) = request.into_parts();
        let Ok(body) = to_bytes(body, self.max_body_bytes).await else {
            return ApiError::new(
                axum::http::StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "the request body is too large to capture",
            )
            .into_response();
        };
        let inbound = InboundRequest {
            method: parts.method.to_string(),
            target: parts
                .uri
                .path_and_query()
                .map_or_else(|| parts.uri.path().to_owned(), ToString::to_string),
            headers: header_pairs(&parts.headers),
            body: body.to_vec(),
        };
        let request = Request::from_parts(parts, Body::from(body));
        let handle = RecordingHandle::default();
        let Ok(response) = baukit_core::capture::scope(handle.clone(), inner.call(request)).await;
        let (parts, body) = response.into_parts();
        let Ok(body) = to_bytes(body, self.max_body_bytes).await else {
            tracing::warn!(target: "baukit_http::capture", "response body too large to capture");
            return ApiError::internal(BodyTooLarge).into_response();
        };
        let exchange = RawExchange {
            method: inbound.method,
            target: inbound.target,
            request_headers: inbound.headers,
            request_body: inbound.body,
            status: parts.status.as_u16(),
            response_headers: header_pairs(&parts.headers),
            response_body: body.to_vec(),
            duration: started.elapsed(),
        };
        let cassette = self.cassette(request_id, recorded_at, &exchange, handle.take());
        let store = self.store.clone();
        let written = tokio::task::spawn_blocking(move || store.write(&cassette)).await;
        match written {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => {
                tracing::warn!(target: "baukit_http::capture", %error, "cassette not written");
            }
            Err(error) => {
                tracing::warn!(target: "baukit_http::capture", %error, "cassette writer failed");
            }
        }
        Response::from_parts(parts, Body::from(body))
    }

    fn cassette(
        &self,
        request_id: String,
        recorded_at: jiff::Timestamp,
        inbound: &RawExchange,
        recording: Recording,
    ) -> Cassette {
        let mut entries = vec![CassetteEntry::Inbound(self.exchange(inbound))];
        entries.extend(
            recording
                .egress
                .iter()
                .map(|exchange| CassetteEntry::Egress(self.exchange(exchange))),
        );
        entries.extend(recording.jobs.into_iter().map(|job| {
            CassetteEntry::Job(JobSnapshot {
                job_id: job.job_id,
                job_type: job.job_type,
                payload: baukit_core::capture::CapturedBody::Json {
                    value: self.redactor.json(job.payload),
                },
            })
        }));
        Cassette {
            header: CassetteHeader {
                format: CASSETTE_FORMAT,
                baukit_version: BAUKIT_VERSION.to_owned(),
                key_id: self.redactor.key_id().to_owned(),
                request_id,
                subject_hash: recording
                    .subject
                    .map(|subject| self.redactor.keyed_hash(subject.as_bytes())),
                recorded_at,
                clock: recording.clock,
            },
            entries,
        }
    }

    fn exchange(&self, raw: &RawExchange) -> Exchange {
        Exchange {
            method: raw.method.clone(),
            target: self.redactor.target(&raw.target),
            request_headers: self.redactor.headers(&raw.request_headers),
            request_body: self.redactor.body(&raw.request_body),
            status: raw.status,
            response_headers: self.redactor.headers(&raw.response_headers),
            response_body: self.redactor.body(&raw.response_body),
            duration_ms: u64::try_from(raw.duration.as_millis()).unwrap_or(u64::MAX),
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("the response body is too large to capture")]
struct BodyTooLarge;

/// Header pairs in order; a value that is not visible ASCII becomes its byte length.
#[must_use]
pub fn header_pairs(headers: &HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| {
            let value = value
                .to_str()
                .map_or_else(|_| format!("<{} bytes>", value.len()), str::to_owned);
            (name.as_str().to_owned(), value)
        })
        .collect()
}

#[cfg(test)]
mod tests;
