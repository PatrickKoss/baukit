//! The hub side of a platform delivery, for tests and trace fixtures only.
//!
//! [`SignedDelivery`] builds what the hub posts to `/platform/inbound`: the
//! `x-suite-*` headers with the HMAC signature, and an optional `tracestate`.
//! [`InboxSendTrace`] logs the SuiteInbox `Send` for a delivery attempt into
//! the product's `baukit_trace_events`. The `hub-stand-in` feature turns this
//! module on. Products never enable it.

use axum::{
    body::Body,
    http::{HeaderMap, HeaderName, HeaderValue, Request, header::CONTENT_TYPE},
};
use baukit_core::webhook_signature::sign_webhook_hmac_sha256;

/// The receiver path the template mounts.
pub const INBOUND_PATH: &str = "/platform/inbound";

/// A header value the stand-in could not build.
#[derive(Debug, thiserror::Error)]
#[error("invalid delivery header {0}")]
pub struct DeliveryHeaderError(&'static str);

/// One signed delivery attempt. A retry of the same attempt reuses the
/// timestamp, delivery ID and body, so the signature stays the same; a new
/// attempt takes a new delivery ID.
#[derive(Clone, Copy, Debug)]
pub struct SignedDelivery<'a> {
    pub source: &'a str,
    pub delivery_id: &'a str,
    pub timestamp: i64,
    pub body: &'a str,
    /// The `tracestate` header value, when the hub sends its trace clock.
    pub tracestate: Option<&'a str>,
}

impl SignedDelivery<'_> {
    /// The delivery headers, signed with `secret`.
    ///
    /// # Errors
    /// [`DeliveryHeaderError`] when the source, delivery ID or `tracestate` is
    /// not a valid header value.
    pub fn headers(&self, secret: &[u8]) -> Result<HeaderMap, DeliveryHeaderError> {
        let signature = sign_webhook_hmac_sha256(
            secret,
            self.timestamp,
            self.delivery_id,
            self.body.as_bytes(),
        );
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        insert(&mut headers, "x-suite-source", self.source)?;
        insert(
            &mut headers,
            "x-suite-timestamp",
            &self.timestamp.to_string(),
        )?;
        insert(&mut headers, "x-suite-delivery-id", self.delivery_id)?;
        insert(&mut headers, "x-suite-signature", &signature)?;
        if let Some(tracestate) = self.tracestate {
            insert(&mut headers, "tracestate", tracestate)?;
        }
        Ok(headers)
    }

    /// The `POST` [`INBOUND_PATH`] request for an in-process router.
    ///
    /// # Errors
    /// As [`Self::headers`].
    pub fn request(&self, secret: &[u8]) -> Result<Request<Body>, DeliveryHeaderError> {
        let mut request = Request::post(INBOUND_PATH)
            .body(Body::from(self.body.to_owned()))
            .map_err(|_| DeliveryHeaderError("request"))?;
        *request.headers_mut() = self.headers(secret)?;
        Ok(request)
    }
}

fn insert(
    headers: &mut HeaderMap,
    name: &'static str,
    value: &str,
) -> Result<(), DeliveryHeaderError> {
    let value = HeaderValue::from_str(value).map_err(|_| DeliveryHeaderError(name))?;
    headers.insert(HeaderName::from_static(name), value);
    Ok(())
}

#[cfg(all(feature = "trace-validation", feature = "postgres"))]
pub use send_trace::InboxSendTrace;

#[cfg(all(feature = "trace-validation", feature = "postgres"))]
mod send_trace {
    use baukit_trace::{
        SelectedTraceSink, TraceError, TraceRecord, TraceRun, database::DatabaseTrace,
    };
    use sqlx::PgPool;

    /// The hub's `Send` lines for SuiteInbox, written to the product database
    /// before each attempt is posted, so they sort before the inbox's lines
    /// for that attempt.
    #[derive(Debug)]
    pub struct InboxSendTrace(DatabaseTrace);

    impl InboxSendTrace {
        /// Writes through `sink`, whose run names the process.
        #[must_use]
        pub const fn from_sink(sink: SelectedTraceSink) -> Self {
            Self(DatabaseTrace::new(sink))
        }

        /// With `BAUKIT_TRACE_DIR` set, logs under `process`; otherwise logs
        /// nothing.
        ///
        /// # Errors
        /// [`TraceError::InvalidName`] when `process` is not ASCII letters,
        /// digits, `_` and `-`.
        pub fn from_env(process: &str) -> Result<Self, TraceError> {
            Ok(Self::from_sink(SelectedTraceSink::from_env(TraceRun::new(
                process, 0,
            )?)))
        }

        /// Logs that attempt `worker` delivers event `event_id` (revision
        /// `revision`) with the hub's own body (`tampered == false`) or a
        /// changed one.
        ///
        /// # Errors
        /// [`TraceError::Database`] when the product database rejects the line.
        pub async fn send(
            &self,
            pool: &PgPool,
            worker: &str,
            event_id: &str,
            revision: u32,
            tampered: bool,
        ) -> Result<(), TraceError> {
            self.0.prepare(pool).await?;
            let record = TraceRecord::new("SuiteInbox", "hub", "Send")
                .arg("w", worker)
                .arg("e", event_id)
                .arg("rev", revision)
                .arg("body", if tampered { "tampered" } else { "good" });
            let mut conn = pool.acquire().await?;
            self.0.record_next(&mut conn, &record).await
        }
    }
}
