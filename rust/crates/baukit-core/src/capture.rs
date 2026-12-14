//! Record-and-replay cassettes and the recording a captured request fills.
//!
//! A cassette is NDJSON. The first line is a [`CassetteHeader`] with
//! [`CASSETTE_FORMAT`], the baukit version and the redaction key id. Every
//! further line is one [`CassetteEntry`]: the inbound exchange, each egress
//! call and each job payload the request enqueued. Bodies and header values in
//! a cassette are already redacted.
//!
//! While a captured request runs, [`scope`] makes a [`RecordingHandle`] the
//! current recording. Outbound clients call [`record_egress`] and job stores
//! call [`record_job`]; outside a captured request both do nothing. An app
//! whose clock is a [`CapturedClock`] also records every wall-clock reading, so
//! a replay gives the app the same times.

mod recording;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use recording::{
    CapturedClock, RawExchange, RawJob, Recording, RecordingHandle, is_recording, record_egress,
    record_job, record_subject, scope,
};

/// The cassette format this crate writes and reads.
pub const CASSETTE_FORMAT: u32 = 1;

/// The request header that asks for capture. Capture runs only when its value is `1`.
pub const CAPTURE_HEADER: &str = "x-baukit-capture";

/// A body as a cassette keeps it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CapturedBody {
    /// No body bytes.
    Empty,
    /// A JSON body whose redacted fields hold keyed hashes.
    Json {
        /// The redacted JSON value.
        value: Value,
    },
    /// A body that is not JSON, kept only as its length and keyed hash.
    Opaque {
        /// The body length in bytes.
        length: usize,
        /// The keyed hash of the body bytes.
        hash: String,
    },
}

/// The first line of a cassette.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CassetteHeader {
    /// The cassette format, [`CASSETTE_FORMAT`] for cassettes this crate writes.
    pub format: u32,
    /// The baukit version that wrote the cassette.
    pub baukit_version: String,
    /// The id of the key the redaction hashes used.
    pub key_id: String,
    /// The id of the captured request, also the cassette's file stem.
    pub request_id: String,
    /// The keyed hash of the subject the request acted for, when the service named one.
    pub subject_hash: Option<String>,
    /// When the request arrived.
    pub recorded_at: jiff::Timestamp,
    /// What each reading of a [`CapturedClock`] returned, in order. Empty in
    /// cassettes written before baukit 0.46 and for apps without that clock.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clock: Vec<jiff::Timestamp>,
}

/// One HTTP request and its response, redacted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exchange {
    /// The request method.
    pub method: String,
    /// The path, or for egress the URL without credentials, with query values hashed.
    pub target: String,
    /// Request headers in order, secret values replaced by a marker.
    pub request_headers: Vec<(String, String)>,
    /// The request body.
    pub request_body: CapturedBody,
    /// The response status code.
    pub status: u16,
    /// Response headers in order, secret values replaced by a marker.
    pub response_headers: Vec<(String, String)>,
    /// The response body.
    pub response_body: CapturedBody,
    /// Milliseconds from the request to the end of the response.
    pub duration_ms: u64,
}

/// The payload of a job a captured request enqueued.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobSnapshot {
    /// The job id the store returned.
    pub job_id: String,
    /// The job type.
    pub job_type: String,
    /// The redacted payload.
    pub payload: CapturedBody,
}

/// One line after the header.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "entry", rename_all = "snake_case")]
pub enum CassetteEntry {
    /// The captured inbound request.
    Inbound(Exchange),
    /// An outbound call the request made, in call order.
    Egress(Exchange),
    /// A job the request enqueued, in enqueue order.
    Job(JobSnapshot),
}

/// A parsed cassette.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cassette {
    /// The header line.
    pub header: CassetteHeader,
    /// The entries in recorded order.
    pub entries: Vec<CassetteEntry>,
}

/// Why a cassette could not be read.
#[derive(Debug, thiserror::Error)]
pub enum CassetteError {
    /// The text has no header line.
    #[error("the cassette is empty")]
    Empty,
    /// A line is not valid JSON of the expected shape.
    #[error("cassette line {line} is malformed")]
    Malformed {
        /// The 1-based line number.
        line: usize,
        /// The parse error.
        #[source]
        source: serde_json::Error,
    },
    /// The header names a format this version does not read.
    #[error(
        "cassette format {found} is not supported; this version reads format {CASSETTE_FORMAT}"
    )]
    UnknownFormat {
        /// The format in the header.
        found: u32,
    },
    /// The cassette was redacted with a different key.
    #[error("the cassette was redacted with key {found}, not {expected}")]
    KeyMismatch {
        /// The key id the reader holds.
        expected: String,
        /// The key id in the header.
        found: String,
    },
}

#[derive(Deserialize)]
struct FormatProbe {
    format: u32,
}

impl Cassette {
    /// Encodes the cassette as NDJSON, one line per header and entry.
    ///
    /// # Errors
    ///
    /// Returns the serializer error, which the cassette types do not produce in practice.
    pub fn to_ndjson(&self) -> Result<String, serde_json::Error> {
        let mut text = serde_json::to_string(&self.header)?;
        text.push('\n');
        for entry in &self.entries {
            text.push_str(&serde_json::to_string(entry)?);
            text.push('\n');
        }
        Ok(text)
    }

    /// Parses NDJSON written by [`Self::to_ndjson`] and checks the format and key id.
    ///
    /// # Errors
    ///
    /// Returns [`CassetteError::UnknownFormat`] for another format,
    /// [`CassetteError::KeyMismatch`] when `expected_key_id` differs from the
    /// header's, and [`CassetteError::Empty`] or [`CassetteError::Malformed`]
    /// for text that is not a cassette.
    pub fn from_ndjson(text: &str, expected_key_id: &str) -> Result<Self, CassetteError> {
        let mut lines = text
            .lines()
            .enumerate()
            .filter(|(_, line)| !line.trim().is_empty());
        let (_, first) = lines.next().ok_or(CassetteError::Empty)?;
        let malformed = |line: usize| move |source| CassetteError::Malformed { line, source };
        let probe: FormatProbe = serde_json::from_str(first).map_err(malformed(1))?;
        if probe.format != CASSETTE_FORMAT {
            return Err(CassetteError::UnknownFormat {
                found: probe.format,
            });
        }
        let header: CassetteHeader = serde_json::from_str(first).map_err(malformed(1))?;
        if header.key_id != expected_key_id {
            return Err(CassetteError::KeyMismatch {
                expected: expected_key_id.to_owned(),
                found: header.key_id,
            });
        }
        let entries = lines
            .map(|(index, line)| serde_json::from_str(line).map_err(malformed(index + 1)))
            .collect::<Result<_, _>>()?;
        Ok(Self { header, entries })
    }

    /// The inbound exchange, when the cassette has one.
    #[must_use]
    pub fn inbound(&self) -> Option<&Exchange> {
        self.entries.iter().find_map(|entry| match entry {
            CassetteEntry::Inbound(exchange) => Some(exchange),
            CassetteEntry::Egress(_) | CassetteEntry::Job(_) => None,
        })
    }

    /// The egress calls in call order.
    pub fn egress(&self) -> impl Iterator<Item = &Exchange> {
        self.entries.iter().filter_map(|entry| match entry {
            CassetteEntry::Egress(exchange) => Some(exchange),
            CassetteEntry::Inbound(_) | CassetteEntry::Job(_) => None,
        })
    }

    /// The enqueued jobs in enqueue order.
    pub fn jobs(&self) -> impl Iterator<Item = &JobSnapshot> {
        self.entries.iter().filter_map(|entry| match entry {
            CassetteEntry::Job(job) => Some(job),
            CassetteEntry::Inbound(_) | CassetteEntry::Egress(_) => None,
        })
    }
}

#[cfg(test)]
mod tests;
