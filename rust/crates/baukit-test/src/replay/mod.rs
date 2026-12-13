//! Read cassettes that `baukit_http::capture` recorded, for replay in tests.
//!
//! [`load`] reads one cassette and refuses an unknown format or a cassette
//! redacted with another key, so an old cassette fails clearly instead of
//! replaying wrong. [`run`] sends the recorded request to an app built with
//! the cassette's egress answers and recorded clock readings, and compares the
//! response by status and redacted body hash.

mod clock;

use std::{convert::Infallible, io, path::Path};

use axum::{
    body::{Body, to_bytes},
    extract::Request,
    http::{HeaderName, HeaderValue, Method, header},
    response::Response,
};
use baukit_core::capture::RecordingHandle;
use baukit_egress::{CassetteTransport, EgressTransport};
use baukit_http::capture::REDACTED;
use tower::{Service, ServiceExt as _};

pub use baukit_core::capture::{
    CASSETTE_FORMAT, CapturedBody, Cassette, CassetteEntry, CassetteError, CassetteHeader,
    Exchange, JobSnapshot,
};
pub use baukit_http::capture::Redactor;
pub use clock::ReplayClock;

/// Why a cassette could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    /// The file could not be read.
    #[error("cassette {path} could not be read")]
    Read {
        /// The cassette path.
        path: String,
        /// The I/O error.
        #[source]
        source: io::Error,
    },
    /// The file is not a cassette this version can replay with this key.
    #[error("cassette {path} cannot be replayed")]
    Cassette {
        /// The cassette path.
        path: String,
        /// Why.
        #[source]
        source: CassetteError,
    },
}

/// Why a loaded cassette could not be replayed.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// The cassette holds no inbound request.
    #[error("the cassette holds no inbound request")]
    NoInbound,
    /// The recorded request body was not JSON, so the cassette holds only its hash.
    #[error("the recorded request body is not JSON and cannot be sent again")]
    OpaqueRequestBody,
    /// The recorded method, target or a header is not valid HTTP.
    #[error("the recorded request is not valid HTTP")]
    InvalidRequest(#[source] axum::http::Error),
    /// The replayed response body could not be read.
    #[error("the replayed response body could not be read")]
    ResponseBody(#[source] axum::Error),
}

/// What the app gets to run against: the cassette's egress answers and clock readings.
#[derive(Clone, Debug)]
pub struct ReplaySetup {
    /// Give this to every `GuardedClient` with `with_transport`.
    pub transport: EgressTransport,
    /// Give this to the app where the captured app had its `CapturedClock`.
    pub clock: ReplayClock,
}

/// The recorded and the replayed response, compared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayOutcome {
    /// The recorded status code.
    pub recorded_status: u16,
    /// The replayed status code.
    pub replayed_status: u16,
    /// The keyed hash of the recorded, redacted response body.
    pub recorded_body_hash: String,
    /// The keyed hash of the replayed response body after the same redaction.
    pub replayed_body_hash: String,
    /// Egress recordings the replay did not use.
    pub unused_egress: usize,
}

impl ReplayOutcome {
    /// True when status and body hash match and every egress recording was used.
    #[must_use]
    pub fn matches(&self) -> bool {
        self.recorded_status == self.replayed_status
            && self.recorded_body_hash == self.replayed_body_hash
            && self.unused_egress == 0
    }
}

/// Replays the inbound request of `cassette` against the app `build` returns.
///
/// `build` gets a [`ReplaySetup`]. Hand its transport to the app's egress
/// clients and its clock to whatever reads time. Headers the capture replaced
/// with a marker are left out, so the app must accept the request without its
/// credentials, for example through a test verifier.
///
/// # Errors
///
/// Returns [`RunError`] when the cassette holds no usable inbound request or
/// the response body cannot be read.
pub async fn run<S>(
    cassette: &Cassette,
    redactor: &Redactor,
    build: impl FnOnce(ReplaySetup) -> S,
) -> Result<ReplayOutcome, RunError>
where
    S: Service<Request, Response = Response, Error = Infallible>,
{
    let inbound = cassette.inbound().ok_or(RunError::NoInbound)?;
    let request = rebuild_request(inbound)?;
    let transport = CassetteTransport::from_cassette(cassette);
    let app = build(ReplaySetup {
        transport: EgressTransport::Cassette(transport.clone()),
        clock: ReplayClock::new(&cassette.header),
    });
    let Ok(response) =
        baukit_core::capture::scope(RecordingHandle::default(), app.oneshot(request)).await;
    let replayed_status = response.status().as_u16();
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .map_err(RunError::ResponseBody)?;
    Ok(ReplayOutcome {
        recorded_status: inbound.status,
        replayed_status,
        recorded_body_hash: body_hash(redactor, &inbound.response_body),
        replayed_body_hash: body_hash(redactor, &redactor.body(&body)),
        unused_egress: transport.remaining(),
    })
}

/// The keyed hash of a redacted body, the value [`run`] compares.
#[must_use]
pub fn body_hash(redactor: &Redactor, body: &CapturedBody) -> String {
    let canonical = match body {
        CapturedBody::Empty => "empty".to_owned(),
        CapturedBody::Json { value } => format!("json:{value}"),
        CapturedBody::Opaque { length, hash } => format!("opaque:{length}:{hash}"),
    };
    redactor.keyed_hash(canonical.as_bytes())
}

fn rebuild_request(inbound: &Exchange) -> Result<Request, RunError> {
    let body = match &inbound.request_body {
        CapturedBody::Empty => Vec::new(),
        CapturedBody::Json { value } => value.to_string().into_bytes(),
        CapturedBody::Opaque { .. } => return Err(RunError::OpaqueRequestBody),
    };
    let mut builder = Request::builder()
        .method(
            Method::from_bytes(inbound.method.as_bytes())
                .map_err(|error| RunError::InvalidRequest(error.into()))?,
        )
        .uri(&inbound.target);
    for (name, value) in &inbound.request_headers {
        let skipped = value == REDACTED
            || name.eq_ignore_ascii_case(header::CONTENT_LENGTH.as_str())
            || name.eq_ignore_ascii_case(baukit_core::capture::CAPTURE_HEADER);
        if skipped {
            continue;
        }
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|error| RunError::InvalidRequest(error.into()))?;
        let value =
            HeaderValue::from_str(value).map_err(|error| RunError::InvalidRequest(error.into()))?;
        builder = builder.header(name, value);
    }
    builder
        .body(Body::from(body))
        .map_err(RunError::InvalidRequest)
}

/// Loads the cassette at `path` for a replay that holds `redactor`'s key.
///
/// # Errors
///
/// Returns [`ReplayError::Read`] when the file cannot be read and
/// [`ReplayError::Cassette`] when its format is unknown, its key id differs
/// from `redactor`'s, or a line is malformed.
pub fn load(path: &Path, redactor: &Redactor) -> Result<Cassette, ReplayError> {
    let text = std::fs::read_to_string(path).map_err(|source| ReplayError::Read {
        path: path.display().to_string(),
        source,
    })?;
    Cassette::from_ndjson(&text, redactor.key_id()).map_err(|source| ReplayError::Cassette {
        path: path.display().to_string(),
        source,
    })
}

#[cfg(test)]
mod tests;
