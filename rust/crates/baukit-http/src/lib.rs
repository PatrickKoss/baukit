//! Shared Axum middleware, HTTP telemetry, and public errors for Baukit services.
//!
//! [`finalize`] applies one consistent request lifecycle: standard extractor and
//! routing errors, request identity, W3C trace extraction and response
//! propagation, route-template spans, HTTP RED metrics, panic and timeout
//! envelopes, body limits, a concurrency limit that sheds with `503` after a
//! bounded queue wait, and explicit CORS. [`route_timeout`] tightens the
//! timeout for a single route.
//!
//! # Example
//!
//! ```rust
//! use axum::{Router, routing::get};
//! use baukit_http::{HttpOptions, RequestId, finalize};
//!
//! async fn hello(request_id: RequestId) -> String {
//!     format!("hello from request {}", request_id.as_str())
//! }
//!
//! let options = HttpOptions::default()
//!     .with_allowed_origins(["https://app.example.com"])?
//!     .with_additional_allowed_headers(["accept", "x-webhook-secret"])?;
//! let app = finalize(Router::new().route("/hello", get(hello)), options);
//! # let _: Router = app;
//! # Ok::<(), baukit_http::HttpOptionsError>(())
//! ```
//!
//! [`classify_http_status`] turns an upstream response into a [`RetryClass`] so
//! outbound clients share one retry policy.
//!
//! # Paginated handler
//!
//! Keyset pagination lives in `baukit_core::pagination` so domain crates can
//! use it without Axum. `PaginationError` converts into [`ApiError`].
//!
//! ```rust
//! use axum::extract::Query;
//! use baukit_core::pagination::{Page, PageKey, PageParams};
//! use baukit_http::{ApiError, ResponseEnvelope};
//! use serde::{Deserialize, Serialize};
//! use uuid::Uuid;
//!
//! #[derive(Deserialize)]
//! struct ListQuery {
//!     limit: Option<i64>,
//!     cursor: Option<String>,
//!     category: Option<String>,
//! }
//!
//! #[derive(Serialize)]
//! struct Filters {
//!     category: Option<String>,
//! }
//!
//! #[derive(Clone, Serialize)]
//! struct Item {
//!     id: Uuid,
//!     name: String,
//! }
//!
//! #[derive(Serialize)]
//! #[serde(rename_all = "camelCase")]
//! struct PageMeta {
//!     next_cursor: Option<String>,
//! }
//!
//! async fn list(
//!     Query(query): Query<ListQuery>,
//! ) -> Result<ResponseEnvelope<Vec<Item>, PageMeta>, ApiError> {
//!     let params = PageParams::new(query.limit, query.cursor)?;
//!     let filters = Filters { category: query.category };
//!     let after = params.decode_cursor(&filters)?;
//!
//!     // Fetch `params.fetch_limit()?` rows ordered by (name, id), starting
//!     // after `after.page_key::<String>()?` when it is present.
//!     let _ = after;
//!     let rows: Vec<Item> = Vec::new();
//!
//!     let page = Page::from_rows(rows, &params, &filters, |item| {
//!         PageKey::new(item.name.clone(), item.id)
//!     })?;
//!     Ok(ResponseEnvelope::new(
//!         page.items,
//!         PageMeta { next_cursor: page.next_cursor },
//!     ))
//! }
//! # let _ = list;
//! ```
//!
//! This crate records HTTP metrics through the [`metrics`] facade and never
//! installs a recorder. The recorder owner must configure
//! `http_request_duration_seconds` with [`DURATION_BUCKETS`].

#![deny(missing_docs)]

pub mod capture;
pub mod client_telemetry;
mod erased;
mod error;
mod extract;
mod idempotency;
mod locale;
mod middleware;
mod nul_refusal;
mod options;
mod precondition;
pub mod retry;
mod route_timeout;
mod routing;
mod security_headers;
mod shedding;
mod webhook_count;

pub use baukit_openapi::{ErrorBody, ErrorEnvelope, ResponseEnvelope, Rfc3339DateTime};
pub use client_telemetry::{
    CLIENT_TELEMETRY_ROUTE, ClientTelemetryOptions, client_telemetry_router,
};
pub use erased::{ErasedHandler, erased};
pub use error::ApiError;
pub use extract::{ApiJson, ApiPath, ApiQuery, Path, Query};
#[cfg(any(feature = "idempotency-postgres", feature = "test-support"))]
pub use idempotency::{
    ClaimError, Claimed, IdempotencyReceipts, NotASuccess, ReceiptClaim, ReceiptRequest,
    ReceiptRetention, StoredAnswer,
};
pub use idempotency::{
    IDEMPOTENCY_KEY, IDEMPOTENCY_KEY_EXPIRED_CODE, IDEMPOTENCY_KEY_IN_PROGRESS_CODE,
    IDEMPOTENCY_KEY_REQUIRED_CODE, IDEMPOTENCY_KEY_REUSED_CODE, INVALID_IDEMPOTENCY_KEY_CODE,
    IdempotencyError, IdempotencyKey, IdempotencyKeyRule, InvalidIdempotencyKey,
    InvalidIdempotencyKeyRule, MAX_IDEMPOTENCY_KEY_BYTES,
};
#[cfg(feature = "test-support")]
pub use idempotency::{MemoryIdempotencyReceipts, MemoryReceiptError, MemoryReceiptTransaction};
#[cfg(feature = "idempotency-postgres")]
pub use idempotency::{
    POSTGRES_IDEMPOTENCY_RECEIPTS_MIGRATION_SQL, PostgresIdempotencyReceipts,
    erase_owner_idempotency_receipts, idempotency_purges, purge_idempotency_answers,
    purge_idempotency_receipts,
};
pub use locale::{
    LocaleQueryOverride, MAX_ACCEPT_LANGUAGE_BYTES, MAX_LOCALE_QUERY_BYTES, MAX_SUPPORTED_LOCALES,
    RequestLocale, RequestLocaleConfig, RequestLocaleConfigError, RequestLocaleRejection,
};
pub use middleware::{
    DURATION_BUCKETS, HTTP_REQUEST_DURATION_SECONDS, HTTP_REQUESTS_IN_FLIGHT, HTTP_REQUESTS_TOTAL,
    MAX_REQUEST_ID_BYTES, RequestId, X_BAUKIT_UNAVAILABLE_SCOPE, X_ORGANIZATION_ID, X_REQUEST_ID,
    current_deadline, extract_trace_context, inject_current_trace_context, inject_trace_context,
    layers,
};
pub use nul_refusal::{NulInJson, RefuseNul, RefuseNulLayer, refuse_nul};
pub use options::{HttpOptions, HttpOptionsError, JsonRejectionCodes, ResponseCachePolicy};
pub use precondition::{
    InvalidEtagPrefix, InvalidIfMatch, MAX_ETAG_PREFIX_BYTES, PreconditionError, Revision,
    RevisionEtag, RevisionOutOfRange, ensure_current_revision,
};
pub use retry::{
    RetryClass, RetryHeaderOptions, classify_http_status, classify_http_status_with_options,
    classify_http_status_with_options_at, classify_transport_error, retry_after_from_headers,
    retry_after_from_headers_at, retry_after_from_headers_with_options,
    retry_after_from_headers_with_options_at,
};
pub use route_timeout::{RouteTimeout, RouteTimeoutLayer, route_timeout};
pub use routing::finalize;
pub use security_headers::{SecurityHeaders, SecurityHeadersLayer, X_BAUKIT_SESSION};
pub use shedding::HTTP_REQUESTS_SHED_TOTAL;
pub use webhook_count::{
    WEBHOOK_REQUESTS_TOTAL, WebhookCount, WebhookCountLayer, count_webhooks, count_webhooks_by,
};

/// The request deadline type returned by [`current_deadline`].
pub use baukit_resilience::Deadline;

/// The metrics facade used by the HTTP lifecycle middleware.
///
/// Applications normally initialize a recorder through `baukit-telemetry`.
pub use metrics;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_deadline;
#[cfg(test)]
mod tests_overload;

// Compiles the README's examples so they cannot drift from the API.
#[doc = include_str!("../README.md")]
#[cfg(doctest)]
struct ReadmeDoctests;
