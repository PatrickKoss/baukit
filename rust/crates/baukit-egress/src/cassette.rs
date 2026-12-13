use std::{
    collections::VecDeque,
    fmt,
    sync::{Arc, Mutex},
};

use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use baukit_core::capture::{CapturedBody, Cassette, Exchange};
use url::Url;

/// Where a [`GuardedClient`](crate::GuardedClient) sends its requests and a
/// [`GuardedConnector`](crate::GuardedConnector) opens its tunnels. Also where a
/// `GuardedGrpcChannel` sends its calls.
#[derive(Clone, Debug, Default)]
pub enum EgressTransport {
    /// The network, through the address policy and DNS pinning.
    #[default]
    Live,
    /// Recorded answers from a cassette; nothing reaches the network and
    /// every tunnel and gRPC call fails.
    Cassette(CassetteTransport),
}

/// Answers egress calls from a cassette's recordings, in recorded order.
///
/// Each call takes the next recording. When its method and its URL without
/// credentials, query and fragment match, the call gets the recorded status,
/// headers and body. Otherwise it fails with [`EgressError::Unrecorded`](crate::EgressError::Unrecorded)
/// and never reaches the network. Clones share the position.
#[derive(Clone, Default)]
pub struct CassetteTransport {
    recordings: Arc<Mutex<VecDeque<Exchange>>>,
}

impl fmt::Debug for CassetteTransport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CassetteTransport")
            .field("remaining", &self.remaining())
            .finish()
    }
}

/// Why a replayed call got no answer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnrecordedReason {
    /// Every recording was already used.
    Exhausted,
    /// The next recording is for another method or URL.
    Mismatch,
    /// The recorded response body was not JSON, so the cassette holds only its hash.
    OpaqueBody,
    /// The call opens a tunnel, and a cassette holds no raw bytes.
    Tunnel,
    /// The call is a gRPC call, and a cassette holds no gRPC messages.
    Grpc,
}

impl fmt::Display for UnrecordedReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Exhausted => "the cassette has no further egress recording",
            Self::Mismatch => "the next recording is for another method or URL",
            Self::OpaqueBody => "the recorded response body is not JSON",
            Self::Tunnel => "a tunnel's bytes cannot be recorded",
            Self::Grpc => "gRPC messages cannot be recorded",
        })
    }
}

/// A recorded answer for one call.
pub(crate) struct RecordedAnswer {
    pub(crate) status: StatusCode,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Vec<u8>,
}

impl CassetteTransport {
    /// Replays `recordings` in order.
    pub fn new(recordings: impl IntoIterator<Item = Exchange>) -> Self {
        Self {
            recordings: Arc::new(Mutex::new(recordings.into_iter().collect())),
        }
    }

    /// Replays the egress entries of `cassette` in recorded order.
    #[must_use]
    pub fn from_cassette(cassette: &Cassette) -> Self {
        Self::new(cassette.egress().cloned())
    }

    /// How many recordings are left.
    #[must_use]
    pub fn remaining(&self) -> usize {
        self.with_recordings(|recordings| recordings.len())
    }

    pub(crate) fn answer(
        &self,
        method: &str,
        url: &Url,
    ) -> Result<RecordedAnswer, UnrecordedReason> {
        let recording = self
            .with_recordings(VecDeque::pop_front)
            .ok_or(UnrecordedReason::Exhausted)?;
        if !recording.method.eq_ignore_ascii_case(method)
            || without_query(&recording.target) != call_target(url)
        {
            return Err(UnrecordedReason::Mismatch);
        }
        let body = match recording.response_body {
            CapturedBody::Empty => Vec::new(),
            CapturedBody::Json { value } => value.to_string().into_bytes(),
            CapturedBody::Opaque { .. } => return Err(UnrecordedReason::OpaqueBody),
        };
        let status =
            StatusCode::from_u16(recording.status).map_err(|_| UnrecordedReason::Mismatch)?;
        Ok(RecordedAnswer {
            status,
            headers: header_map(&recording.response_headers),
            body,
        })
    }

    fn with_recordings<T>(&self, read: impl FnOnce(&mut VecDeque<Exchange>) -> T) -> T {
        match self.recordings.lock() {
            Ok(mut recordings) => read(&mut recordings),
            Err(poisoned) => read(&mut poisoned.into_inner()),
        }
    }
}

/// The URL a recording is matched on: scheme, host, port and path.
pub(crate) fn call_target(url: &Url) -> String {
    let mut target = url.clone();
    target.set_query(None);
    target.set_fragment(None);
    let _no_credentials = target.set_username("");
    let _no_password = target.set_password(None);
    target.to_string()
}

fn without_query(target: &str) -> &str {
    target.split(['?', '#']).next().unwrap_or_default()
}

fn header_map(pairs: &[(String, String)]) -> HeaderMap {
    pairs
        .iter()
        .filter_map(|(name, value)| {
            Some((
                HeaderName::from_bytes(name.as_bytes()).ok()?,
                HeaderValue::from_str(value).ok()?,
            ))
        })
        .collect()
}
