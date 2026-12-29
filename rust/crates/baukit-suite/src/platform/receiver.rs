use baukit_core::clock::{Clock, SystemClock};
use std::sync::Arc;

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use baukit_config::{LiveSecret, LiveSecretGroup};
use baukit_core::webhook_signature::verify_webhook_hmac_sha256;
use baukit_http::{ApiError, ErrorEnvelope, count_webhooks};
use sha2::{Digest, Sha256};

use super::*;
use crate::domain::{SUITE_MAX_BODY_BYTES, signature_timestamp_valid};

const MAX_DELIVERY_ID_BYTES: usize = 256;

pub struct PlatformReceiver<I, H, K = SystemClock> {
    decoder: PlatformEventDecoder,
    secrets: LiveSecretGroup<2>,
    inbox: Arc<I>,
    handler: Arc<H>,
    clock: Arc<K>,
    body_limit: usize,
}
impl<I, H, K> Clone for PlatformReceiver<I, H, K> {
    fn clone(&self) -> Self {
        Self {
            decoder: self.decoder.clone(),
            secrets: self.secrets.clone(),
            inbox: Arc::clone(&self.inbox),
            handler: Arc::clone(&self.handler),
            clock: Arc::clone(&self.clock),
            body_limit: self.body_limit,
        }
    }
}
impl<I: PlatformInbox, H: PlatformEventHandler> PlatformReceiver<I, H> {
    /// Accepts events signed with `current` or `previous` and reads both on every request.
    /// `previous` may equal `current`, which is its value outside a rotation.
    ///
    /// # Errors
    ///
    /// `PlatformError::Invalid` when a secret is empty or the two come from separate loads.
    pub fn new(
        decoder: PlatformEventDecoder,
        current: LiveSecret,
        previous: Option<LiveSecret>,
        inbox: Arc<I>,
        handler: Arc<H>,
    ) -> Result<Self, PlatformError> {
        let previous = previous.unwrap_or_else(|| current.clone());
        let secrets =
            LiveSecretGroup::new([current, previous]).map_err(|_| PlatformError::Invalid)?;
        if secrets.current().expose().contains(&"") {
            return Err(PlatformError::Invalid);
        }
        Ok(Self {
            decoder,
            secrets,
            inbox,
            handler,
            clock: Arc::new(SystemClock),
            body_limit: SUITE_MAX_BODY_BYTES,
        })
    }
}
impl<I: PlatformInbox, H: PlatformEventHandler, K: Clock> PlatformReceiver<I, H, K> {
    #[must_use]
    pub fn with_clock<C: Clock>(self, clock: Arc<C>) -> PlatformReceiver<I, H, C> {
        PlatformReceiver {
            decoder: self.decoder,
            secrets: self.secrets,
            inbox: self.inbox,
            handler: self.handler,
            clock,
            body_limit: self.body_limit,
        }
    }
    /// # Errors
    ///
    /// `PlatformError::Invalid` when `body_limit` is 0.
    pub fn with_body_limit(mut self, body_limit: usize) -> Result<Self, PlatformError> {
        if body_limit == 0 {
            return Err(PlatformError::Invalid);
        }
        self.body_limit = body_limit;
        Ok(self)
    }
}

pub fn router<I: PlatformInbox, H: PlatformEventHandler, K: Clock>(
    state: PlatformReceiver<I, H, K>,
) -> Router {
    let count = count_webhooks(state.decoder.source_app().to_owned());
    let route = post(inbound::<I, H, K>).route_layer(count);
    Router::new()
        .route("/platform/inbound", route)
        .with_state(state)
}

#[derive(utoipa::OpenApi)]
#[openapi(paths(inbound))]
pub struct PlatformOpenApi;

#[utoipa::path(
    post,
    path = "/platform/inbound",
    operation_id = "platform_inbound",
    summary = "Receive a signed hub event",
    description = "Authenticates raw JSON using the X-Suite signature headers. Duplicate and unknown events are acknowledged. Unavailable handlers or storage return 503 for retry.",
    request_body(content = inline(inbound_schema::InboundEvent), content_type = "application/json"),
    params(
        ("x-suite-source" = String, Header, description = "Configured hub source"),
        ("x-suite-timestamp" = String, Header, description = "Canonical Unix seconds within 300 seconds"),
        ("x-suite-delivery-id" = String, Header, description = "Delivery attempt ID"),
        ("x-suite-signature" = String, Header, description = "HMAC-SHA256 signature")
    ),
    responses(
        (status = 204, description = "Applied, duplicate or unknown event"),
        (status = 401, description = "Invalid signature headers", body = ErrorEnvelope),
        (status = 409, description = "Event ID reused with changed bytes", body = ErrorEnvelope),
        (status = 413, description = "Body too large", body = ErrorEnvelope),
        (status = 415, description = "JSON content type required", body = ErrorEnvelope),
        (status = 422, description = "Invalid event", body = ErrorEnvelope),
        (status = 503, description = "Retry after handler or storage failure", body = ErrorEnvelope)
    ),
    tag = "platform"
)]
async fn inbound<I: PlatformInbox, H: PlatformEventHandler, K: Clock>(
    State(state): State<PlatformReceiver<I, H, K>>,
    headers: HeaderMap,
    body: Body,
) -> Result<StatusCode, ApiError> {
    let body = to_bytes(body, state.body_limit).await.map_err(|_| {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "body_too_large",
            "The request body is too large",
        )
    })?;
    let invalid_signature = || {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            "platform_signature_invalid",
            "A valid platform signature is required",
        )
    };
    let required = |name| single_header(&headers, name).ok_or_else(invalid_signature);
    let timestamp = required("x-suite-timestamp")?;
    let parsed = timestamp.parse::<i64>().map_err(|_| invalid_signature())?;
    let now = state.clock.now();
    let delivery_id = required("x-suite-delivery-id")?;
    if parsed < 0
        || parsed.to_string() != timestamp
        || !signature_timestamp_valid(parsed, now.as_second())
        || delivery_id.is_empty()
        || delivery_id.len() > MAX_DELIVERY_ID_BYTES
        || delivery_id.chars().any(char::is_control)
        || required("x-suite-source")? != state.decoder.source_app()
        || !signed_by(
            &state.secrets,
            parsed,
            delivery_id,
            &body,
            required("x-suite-signature")?,
        )
    {
        return Err(invalid_signature());
    }
    if !single_header(&headers, "content-type")
        .and_then(|s| s.split(';').next())
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "platform_content_type_invalid",
            "The request content type must be JSON",
        ));
    }
    let event = state.decoder.decode(&body, now).map_err(api_error)?;
    #[cfg(feature = "trace-validation")]
    let event = match single_header(&headers, "tracestate").and_then(baukit_trace::tracestate_clock)
    {
        Some(clock) => event.with_trace_clock(clock),
        None => event,
    };
    #[cfg(feature = "trace-validation")]
    let event = event.with_trace_delivery(delivery_id);
    let handler = TimedHandler {
        inner: Arc::clone(&state.handler),
        now,
    };
    state
        .inbox
        .receive(&event, Sha256::digest(&body).into(), &handler)
        .await
        .map_err(api_error)?;
    Ok(StatusCode::NO_CONTENT)
}
fn signed_by(
    secrets: &LiveSecretGroup<2>,
    timestamp: i64,
    delivery_id: &str,
    body: &[u8],
    signature: &str,
) -> bool {
    let current = secrets.current();
    let candidates = current.expose().map(str::as_bytes);
    verify_webhook_hmac_sha256(candidates, timestamp, delivery_id, body, signature)
}
fn single_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}
/// Retry hint for a 503 while the inbox or the handler cannot take an event.
const UNAVAILABLE_RETRY_SECONDS: u64 = 5;

fn api_error(error: PlatformError) -> ApiError {
    let status = match error {
        PlatformError::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        PlatformError::Invalid => StatusCode::UNPROCESSABLE_ENTITY,
        PlatformError::EventIdConflict => StatusCode::CONFLICT,
    };
    let response = ApiError::new(
        status,
        error.to_string(),
        "The platform event could not be received",
    );
    if error == PlatformError::Unavailable {
        return response.with_retry_after(UNAVAILABLE_RETRY_SECONDS);
    }
    response
}

struct TimedHandler<H> {
    inner: Arc<H>,
    now: jiff::Timestamp,
}
impl<H: PlatformEventHandler> PlatformEventHandler for TimedHandler<H> {
    type Prepared = H::Prepared;
    async fn prepare(&self, event: &PlatformEvent) -> Result<Option<H::Prepared>, PlatformError> {
        self.inner.prepare_at(event, self.now).await
    }
    async fn handle(
        &self,
        event: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        self.inner.handle(event, context).await
    }
}
