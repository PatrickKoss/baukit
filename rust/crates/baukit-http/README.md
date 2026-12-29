# baukit-http

`baukit-http` gives every Baukit service one request lifecycle. `finalize` wraps a router with
extractor and routing errors, request identity, W3C trace extraction and propagation, route-template
spans, HTTP RED metrics, panic and timeout envelopes, body and concurrency limits, and explicit CORS.

```rust
use axum::{Router, routing::get};
use baukit_http::{HttpOptions, JsonRejectionCodes, RequestId, finalize};

async fn hello(request_id: RequestId) -> String {
    format!("hello from request {}", request_id.as_str())
}

let options = HttpOptions::default()
    .with_allowed_origins(["https://app.example.com"])?
    .with_additional_allowed_headers(["accept", "x-webhook-secret"])?
    .with_json_rejection_codes(JsonRejectionCodes::default());
let app = finalize(Router::new().route("/hello", get(hello)), options);
# let _: Router = app;
# Ok::<(), baukit_http::HttpOptionsError>(())
```

Defaults are a 2 MiB body limit, 1,024 concurrent requests, and a 30 second timeout. CORS origins
start empty and have to be named; there is no permissive default to forget to tighten.

## Overload and slow routes

A request waits at most `queue_timeout` (default 1 second, `HttpOptions::with_queue_timeout`) for
one of the concurrency permits. If none frees up, it gets `503 unavailable` with `Retry-After: 1`
and `x-baukit-unavailable-scope: service`, and counts in
`http_requests_shed_total{reason="concurrency"}`. Before this, excess requests sat in
the queue until the 30 second timeout and came back as a `504` with nothing telling the client when
to retry.

`route_timeout` gives one route a tighter timeout inside the global one:

```rust
use std::time::Duration;
use axum::{Router, routing::get};
use baukit_http::route_timeout;

let app: Router = Router::new().route(
    "/search",
    get(|| async { "results" }).layer(route_timeout(Duration::from_secs(1))),
);
```

An override longer than the global timeout does nothing, because the global timeout still wraps it.

## Browser-visible headers

Browsers hide response headers from cross-origin scripts unless `Access-Control-Expose-Headers`
names them. The default exposed set is `x-request-id`, `traceparent`, `tracestate`,
`Retry-After`, `x-baukit-unavailable-scope`, `RateLimit-Limit`, `RateLimit-Remaining`,
`RateLimit-Reset`, `ETag`, and `Location`.
That covers the request identity, every header `baukit-ratelimit` emits, the revision validator,
and the address of a created resource. The default allowed request headers are `Authorization`,
`Content-Type`, `If-Match`, `Idempotency-Key`, `x-request-id`, `x-organization-id`, `traceparent`, and `tracestate`, so
a browser can send a conditional or keyed write. Add product headers with `with_additional_exposed_headers`:

```rust
use baukit_http::HttpOptions;

let options = HttpOptions::default()
    .with_allowed_origins(["https://app.example.com"])?
    .with_additional_exposed_headers(["x-next-cursor"])?;
assert_eq!(options.additional_exposed_headers().len(), 1);
# Ok::<(), baukit_http::HttpOptionsError>(())
```

CORS headers only reach responses produced inside `finalize`. Add authentication and rate-limit
layers to the router before calling `finalize`, or their 401 and 429 responses reach the browser
without CORS headers and look like network errors.

## Cache policy

API responses usually carry per-user data, so `finalize` adds `Cache-Control: private, no-store` to
every response that has no `Cache-Control` header yet. A handler that sets its own value keeps it,
which is how a public document such as an OpenAPI file opts into caching. Products that own the
header everywhere turn the default off:

```rust
use baukit_http::{HttpOptions, ResponseCachePolicy};

let options = HttpOptions::default().with_response_cache_policy(ResponseCachePolicy::HandlerOwned);
assert_eq!(options.response_cache_policy(), ResponseCachePolicy::HandlerOwned);
```

The `baukit-ops` health, readiness, build-info, and metrics routes run on the separate operations
listener without these layers, so the policy does not touch them.

## Errors say the same thing every time

`ApiError` produces the `{ "error": { "code", "message", "requestId", "details" } }` envelope from
`baukit-openapi`, so the documented schema and the actual response body come from one type.

Constructors cover the usual cases: `bad_request`, `validation_field`, `unauthenticated`,
`permission_denied`, `not_found`, `conflict`, `rate_limited(retry_after)` for `429`, and
`unavailable(retry_after)` for outages. `rate_limited` and `unavailable` send `Retry-After` rounded
up to whole seconds, never below 1. The two for `401`, `unauthenticated` and `unauthorized(message)`,
send `WWW-Authenticate: Bearer`, and `with_header` replaces that challenge. `unavailable` returns
`503`, so a client can tell an outage from a bug and back off.
`@baukit/api-runtime` then holds back only the route that answered. When every route fails for the
same reason, such as a database that is down, write `ApiError::unavailable(delay).service_wide()`. It
adds `x-baukit-unavailable-scope: service`, and the client holds back the whole origin.

Give the answer its reason with `ApiError::unavailable(delay).with_cause(error)`. The response then writes
one ERROR line, `request answered as unavailable`, with the source location of the caller, the messages of
the error and its sources, and the SQLSTATE, table and constraint of a database error. A `503` without a
cause, also one from `ApiError::new`, writes the line at WARN. The client sees no difference. baukit removes
the values of a row from a database error, but not from a message that your own error type builds.

The interesting one is `internal`:

```rust
use baukit_http::ApiError;

# fn example(error: std::io::Error) -> ApiError {
ApiError::internal(error)
# }
```

It takes ownership of the cause, keeps it for logging, and returns a flat "An internal error
occurred" to the client. Leaking a driver error to a caller is how connection strings, table names,
and internal hostnames end up in someone's browser console. The type makes doing it right the shorter
path.

Use `with_header` to add response headers without wrapping `ApiError`. `with_retry_after` writes a
`Retry-After` value in delta seconds on any other error. A quota response takes the wait the limiter
reports:

```rust
use std::time::Duration;

use axum::http::{HeaderValue, header};
use baukit_http::ApiError;

# fn quota_error(retry_after: Duration) -> ApiError {
ApiError::rate_limited(retry_after)
    .with_header(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))
# }
```

If code adds `X-Request-Id` through `with_header`, the request middleware replaces it with the
request's actual ID.

Extractor and routing failures produce the same envelope. A malformed JSON body should not return
Axum's default plain-text rejection while every other error on the service returns structured JSON;
clients then need two parsers for one API.

### JSON rejection classes

`ApiJson<T>` keeps the reason Axum rejected a JSON body. Replace the codes with
`HttpOptions::with_json_rejection_codes`. The default class codes are:

| Rejection | Status | Default code | Safe detail |
| --- | ---: | --- | --- |
| Body exceeds the configured limit | 413 | `payload_too_large` | None |
| Missing or invalid JSON content type | 415 | `unsupported_media_type` | None |
| Malformed JSON | 400 | `invalid_json` | `body: must contain valid JSON` |
| JSON does not match the target type | 422 | `validation_failed` | `body: must match the request schema` |

Use `JsonRejectionCodes::new` when a product already has different public codes:

```rust
use baukit_http::{HttpOptions, JsonRejectionCodes};

let codes = JsonRejectionCodes::new(
    "payload_too_large",
    "invalid_content_type",
    "malformed_payload",
    "invalid_payload",
)?;
let options = HttpOptions::default().with_json_rejection_codes(codes);
# let _ = options;
# Ok::<(), baukit_http::HttpOptionsError>(())
```

Baukit never copies the submitted body, Axum rejection text, or serde parser details into the
response or request logs. Products map the stable codes to their own user-facing text. Products also
set route-specific body limits, for example with Axum's `DefaultBodyLimit`.

The global `HttpOptions::body_size_limit` uses the configured body-too-large code.

### NUL characters

PostgreSQL cannot store U+0000 in `text` and `jsonb`. Add `refuse_nul()` to the product's router, and a
request with the character gets `400 validation_failed` with the detail `url` or `body` instead of a failed
database write:

```rust
use axum::{Extension, Router, routing::post};
use baukit_http::{ApiJson, HttpOptions, NulInJson, finalize, refuse_nul};

async fn save(ApiJson(_note): ApiJson<serde_json::Value>) {}

let sync = post(save).layer(Extension(NulInJson::Allowed));
let routes = Router::new().route("/notes", post(save)).route("/sync", sync);
let app = finalize(routes.layer(refuse_nul()), HttpOptions::default());
# let _: Router = app;
```

The layer checks the path and the query of every route. `ApiJson` checks the body, because it has the whole text
in memory anyway: a streamed upload stays a stream, and the body limits stay as they are. A handler that reads
its body with `Bytes` or `axum::Json` uses `baukit_core::limits::check_json_no_nul` itself. Give a route
`NulInJson::Allowed` when one bad entry must not fail the whole request, as in a sync push.

## Request locale extraction

`RequestLocale` selects only from product-configured locales. Put `RequestLocaleConfig` in Axum
state directly, or derive `FromRef` for a field in the application state.

```rust
use axum::{Router, routing::get};
use baukit_http::{LocaleQueryOverride, RequestLocale, RequestLocaleConfig};

async fn greeting(locale: RequestLocale) -> String {
    format!("locale={}", locale.as_str())
}

let locale_config = RequestLocaleConfig::new(
    ["en", "de", "es-MX"],
    "en",
    LocaleQueryOverride::parameter("locale")?,
)?;
let app = Router::new()
    .route("/greeting", get(greeting))
    .with_state(locale_config);
# let _: Router = app;
# Ok::<(), baukit_http::RequestLocaleConfigError>(())
```

An enabled, percent-decoded query override wins over `Accept-Language`. An unsupported explicit
query locale is a 400 validation error. Header choices use the highest quality value, then header
order for equal values. Locale lookup checks an exact configured tag, a configured regional tag for
a bare language, then progressively shorter requested tags. Configuration order resolves multiple
matches for one range. A wildcard selects the first configured locale. Missing or unmatched headers
use the configured fallback.

Malformed percent escapes, duplicate override parameters, malformed language ranges or quality
values, and oversized inputs return a 400 `validation_failed` envelope. The raw query limit is 2,048
bytes and the combined `Accept-Language` limit is 1,024 bytes. The extractor does not log or return
submitted values.

This API is additive. Existing handlers keep their current locale behavior until they add
`RequestLocaleConfig` to state and accept `RequestLocale`. Product locale lists and translated copy
remain outside `baukit-http`.

## Request identity and tracing

Every request carries a `RequestId`, echoed in `X-Request-Id` and available as an extractor. It goes
into the error envelope too, so a user reporting a failure hands you the exact ID to grep for.

`extract_trace_context` reads inbound W3C trace headers and `inject_trace_context` puts the current
context on an outbound request, which is what keeps one trace intact across service hops. Spans are
named by route template rather than by concrete path, so `/widgets/{id}` is one span name instead of
one per widget.

When a request finishes, the middleware writes one `request completed` line at `info` with the
method, the `route` template, the status and `duration_seconds`. The line sits inside the request
span, so the JSON log format adds `request_id`, `trace_id` and `span_id`. It never holds the
concrete path, the query or a header.

## Metrics

The crate records `http_requests_total`, `http_request_duration_seconds`, `http_requests_in_flight`
and `http_requests_shed_total` through the `metrics` facade and never installs a recorder. The recorder
owner, normally `baukit-telemetry`, configures the duration histogram with `DURATION_BUCKETS`. The
top bucket is 30 seconds, the default timeout. `http_requests_in_flight` counts only requests that
hold a permit, so queued requests do not inflate it.

One recorder per process is the reason for that split. Two crates each installing their own is a
runtime conflict, and buckets configured in two places drift apart.

### Count incoming webhooks

`count_webhooks` counts the calls of one webhook route in `webhook_requests_total` by `sender`,
`status` and `outcome`:

```rust
use axum::{Router, http::StatusCode, routing::post};
use baukit_http::count_webhooks;

async fn receive() -> StatusCode {
    StatusCode::NO_CONTENT
}

let route = post(receive).route_layer(count_webhooks("billing"));
let app: Router = Router::new().route("/v1/billing/webhooks", route);
```

The sender is a name from code or config, the `<name>` of the route's `[ingress.<name>]` entry
in `data-inventory.toml`. For a route with several senders, `count_webhooks_by` takes a function
that maps the headers to a configured name, and `None` counts as `unknown`. The outcome follows
the status, so answer `401` to a bad signature (`revoked`) and `422` to an unusable event
(`permanent`). `RetryClass::outcome` maps a `RetryClass` to its webhook outcome label. Only
`success` shows that the sender itself called.

## Keyset pagination

`baukit_core::pagination` owns `PageParams`, `Page`, `PageKey`, and `Cursor`, which implement keyset
pagination with opaque cursors bound to the request filters. They live in `baukit-core` behind its
`pagination` feature, so domain and service crates can build pages without depending on Axum.
`baukit-http` enables that feature and converts `PaginationError` into a field-level `ApiError`:

```rust
# use axum::extract::Query;
# use baukit_core::pagination::{Page, PageKey, PageParams};
# use baukit_http::{ApiError, ResponseEnvelope};
# use serde::{Deserialize, Serialize};
# use uuid::Uuid;
# #[derive(Deserialize)]
# struct ListQuery { limit: Option<i64>, cursor: Option<String>, category: Option<String> }
# #[derive(Serialize)]
# struct Filters { category: Option<String> }
# #[derive(Clone, Serialize)]
# struct Item { id: Uuid, name: String }
# #[derive(Serialize)]
# #[serde(rename_all = "camelCase")]
# struct PageMeta { next_cursor: Option<String> }
async fn list(
    Query(query): Query<ListQuery>,
) -> Result<ResponseEnvelope<Vec<Item>, PageMeta>, ApiError> {
    let params = PageParams::new(query.limit, query.cursor)?;
    let filters = Filters { category: query.category };
    let after = params.decode_cursor(&filters)?;

    // Fetch `params.fetch_limit()?` rows ordered by (name, id), starting after
    // `after.page_key::<String>()?` when it is present.
    # let _ = after;
    let rows: Vec<Item> = Vec::new();

    let page = Page::from_rows(rows, &params, &filters, |item| {
        PageKey::new(item.name.clone(), item.id)
    })?;
    Ok(ResponseEnvelope::new(page.items, PageMeta { next_cursor: page.next_cursor }))
}
# let _ = list;
```

Binding the cursor to the filters is what makes it safe. A cursor from a `category=books` query
replayed against `category=tools` is rejected instead of paging through the wrong result set from a
meaningless offset. Keyset beats `OFFSET` for the usual reason: page 500 costs the same as page 1,
and rows inserted mid-scroll do not shift everything down by one.

`Cursor::decode` rejects input longer than `MAX_CURSOR_BYTES` (4096) with
`PaginationError::InvalidCursor` before it decodes anything, and `Cursor::encode` refuses to issue a
cursor above that bound.

## Revision preconditions

A write that must not overwrite someone else's change carries the ETag from the last read in
`If-Match`. `RevisionEtag` formats and parses strong ETags of the form `"<prefix><revision>"`. The
prefix is the product's, such as `rev-` or `settings-`, and may be empty. It is compared byte for
byte, so `REV-4` does not match `rev-`. The revision is a `Revision`, a non-negative integer up to
`i64::MAX` in canonical decimal: `0` is valid, `01`, `+1`, and `-0` are not.

```rust
use axum::http::{HeaderMap, StatusCode, header};
use baukit_http::{ApiError, Revision, RevisionEtag, ensure_current_revision};

const PLAN_ETAG: RevisionEtag<'static> = RevisionEtag::new("rev-");

async fn update_plan(headers: HeaderMap) -> Result<(StatusCode, HeaderMap), ApiError> {
    let expected = PLAN_ETAG.required_if_match(&headers)?;
    let stored = Revision::try_from(7_i64)?;
    ensure_current_revision(expected, stored)?;
    let mut response = HeaderMap::new();
    response.insert(header::ETAG, PLAN_ETAG.header_value(Revision::try_from(8_i64)?));
    Ok((StatusCode::OK, response))
}
# let _ = update_plan;
```

Each route picks `required_if_match` or `optional_if_match`. The parser accepts exactly one strong
ETag, with surrounding spaces and tabs trimmed. Every failure is a `PreconditionError` that
converts into `ApiError`:

| Case | Status | `code` | `details` |
| --- | --- | --- | --- |
| Required header missing | 428 | `precondition_required` | none |
| `*`, weak ETag, list, repeated header, non-ASCII bytes, wrong prefix, bad revision | 400 | `invalid_if_match` | `reason`, one of the `InvalidIfMatch::reason` values |
| Revision is not the stored one | 412 | `precondition_failed` | `currentRevision` when known |

The comparison against storage stays in the product, because it usually happens inside the
update statement. `ensure_current_revision` turns a mismatch into the 412. When the store only
reports that nothing matched, return `PreconditionError::Stale { current: None }`. A stored value
outside the `Revision` range converts into a 500 through `RevisionOutOfRange`.

`RevisionEtag::new` panics on an invalid prefix, which is a compile error in a `const`. Use
`RevisionEtag::try_new` for a prefix built at runtime, such as one that embeds a resource ID.
`baukit-openapi` documents the header parameter and the `ETag` response header with
`document_if_match` and `document_etag`. The shared vectors live in
`fixtures/etag-preconditions/vectors-v1.json`.

## Idempotency keys

A client that loses the response to a create resends it with the same `Idempotency-Key`, and the
server replays the stored result instead of creating a second row. `IdempotencyKeyRule` parses the
header with bounds the route chooses. `IdempotencyReceipts` stores the results.
[Replay-safe mutations](../../../docs/platform/replay-safe-mutations.md) is the protocol.

```rust
use axum::http::{HeaderMap, StatusCode};
use baukit_http::{ApiError, IdempotencyError, IdempotencyKeyRule};

const CREATE_NOTE_KEY: IdempotencyKeyRule = IdempotencyKeyRule::new(1, 128);

# enum Claim { New, Replay(StatusCode), Reused }
# fn claim_in_transaction(_key: &str) -> Claim { Claim::New }
async fn create_note(headers: HeaderMap) -> Result<StatusCode, ApiError> {
    let key = CREATE_NOTE_KEY.required(&headers)?;
    match claim_in_transaction(key.as_str()) {
        Claim::Replay(stored_status) => Ok(stored_status),
        Claim::Reused => Err(IdempotencyError::Reused.into()),
        Claim::New => Ok(StatusCode::CREATED),
    }
}
# let _ = create_note;
```

Each route picks `required` or `optional`. An optional route with no header returns `Ok(None)` and
runs without a replay record. A key is one header of `min..=max` bytes of visible ASCII, and `max`
is at most `MAX_IDEMPOTENCY_KEY_BYTES` (255). The value is opaque. Nothing is trimmed, and quotes
are part of it. `IdempotencyKey`'s `Debug` output hides the value. `IdempotencyKeyRule::new`
panics on bad bounds, which is a compile error in a `const`; `try_new` returns
`InvalidIdempotencyKeyRule` instead.

| Case | Status | `code` | `details` |
| --- | --- | --- | --- |
| Required header missing | 400 | `idempotency_key_required` | none |
| Repeated header, empty, too short, too long, or a byte outside visible ASCII | 400 | `invalid_idempotency_key` | `reason`, one of the `InvalidIdempotencyKey::reason` values |
| Same key and scope with a different fingerprint | 409 | `idempotency_key_reused` | none |
| The first request with the key is still running | 409 | `idempotency_key_in_progress` | none |
| The first request committed, and its answer is gone | 409 | `idempotency_key_expired` | none |

A product with a replay table of its own returns `IdempotencyError::Reused`, `InProgress` or
`Expired` from its lookup. The `baukit-test` replay-safe mutation check proves that lookup against
real PostgreSQL.

### Keep receipts in PostgreSQL

Turn on `idempotency-postgres` and copy `POSTGRES_IDEMPOTENCY_RECEIPTS_MIGRATION_SQL` into a
migration of the product. The logins of the API and of the maintenance run need `SELECT`, `INSERT`,
`UPDATE` and `DELETE` on `baukit_idempotency_receipts`. Neither needs to own it.

```rust
use axum::http::StatusCode;
use baukit_http::{
    ApiError, ClaimError, Claimed, IdempotencyKey, IdempotencyReceipts,
    PostgresIdempotencyReceipts, ReceiptRequest, StoredAnswer,
};
use jiff::Timestamp;
use sqlx::PgPool;

async fn create_note(
    pool: &PgPool,
    receipts: &PostgresIdempotencyReceipts,
    owner: &str,
    key: &IdempotencyKey<'_>,
    title: &str,
) -> Result<StoredAnswer, ApiError> {
    let request = ReceiptRequest::new(owner, "create_note", key, title.as_bytes());
    let mut transaction = pool.begin().await.map_err(ApiError::internal)?;
    let claimed = receipts
        .claim(&mut *transaction, &request, Timestamp::now())
        .await
        .map_err(|error| match error {
            ClaimError::Refused(refusal) => refusal.into(),
            ClaimError::Store(error) => ApiError::internal(error),
        })?;
    let claim = match claimed {
        Claimed::Replay(answer) => return Ok(answer),
        Claimed::Fresh(claim) => claim,
    };
    sqlx::query("INSERT INTO notes (owner, title) VALUES ($1, $2)")
        .bind(owner)
        .bind(title)
        .execute(&mut *transaction)
        .await
        .map_err(ApiError::internal)?;
    let answer = StoredAnswer::new(StatusCode::CREATED, br#"{"created":true}"#.to_vec())
        .map_err(ApiError::internal)?;
    receipts
        .finish(&mut *transaction, claim, &answer)
        .await
        .map_err(ApiError::internal)?;
    transaction.commit().await.map_err(ApiError::internal)?;
    Ok(answer)
}
# let _ = create_note;
```

A real handler passes the target and the normalized body as the last argument of
`ReceiptRequest::new`, as the protocol describes under "Fingerprint".

- Claim before the statements that take locks, and before every check that can answer with a
  conflict. The claim runs in a savepoint with its own `lock_timeout`. After a refusal the
  transaction still works, and later statements keep the `lock_timeout` from before.
- Return an error after the claim and let the transaction roll back when you reject the request.
  That removes the receipt, so the next send of the key runs. `StoredAnswer::new` refuses a status
  outside 2xx.
- A transaction with a claim that was not finished cannot commit. PostgreSQL answers with 23000.
- Use `READ COMMITTED`, the default. Under a stricter level a claim that waited for a parallel
  request ends with the serialization failure 40001, and the caller has to repeat the transaction.
- Add `idempotency_purges(pool)` to the maintenance run. `baukit check` fails without it.

A receipt answers for 24 hours. Then the purge clears the answer, and the row refuses its key with
`idempotency_key_expired` for 30 more days. Choose others with `ReceiptRetention`. A client has to
stop using a key before both are over, because after that the effect runs again.

### Receipts and erasure

An answer can hold personal data. Give the table an entry in `data-inventory.toml`:

```toml
[tables.baukit_idempotency_receipts]
purpose = "service"
retention = "answer 24 hours, row 31 days"
legal_basis = "Art. 6(1)(b) GDPR"
erasure = { delete = "DELETE FROM baukit_idempotency_receipts WHERE owner = $1" }
export = { exempt = "copies of answers that the account's own records already hold" }

[tables.baukit_idempotency_receipts.columns]
owner = { category = "user-id", personal = true }
operation = { category = "operational", personal = false }
key_digest = { category = "operational", personal = false }
fingerprint = { category = "operational", personal = false }
finished = { category = "operational", personal = false }
status = { category = "operational", personal = false }
body = { category = "user-content", personal = true }
expires_at = { category = "operational", personal = false }
forget_at = { category = "operational", personal = false }
```

Call `erase_owner_idempotency_receipts` in the erasure. It does not see a claim that another
transaction has not committed yet. One of two things stops that claim from leaving a receipt behind:

- Open the transaction of the handler with `baukit_erasure::begin_fenced_write(&pool)` instead of
  `pool.begin()`. The erasure waits for it, and a write that starts later is refused.
- Or add a foreign key in the migration of the product. This one fits owners that are uuids:

```sql
ALTER TABLE baukit_idempotency_receipts
    ADD COLUMN owner_id uuid GENERATED ALWAYS AS (owner::uuid) STORED
    REFERENCES owners (id) ON DELETE CASCADE;
```

With the key, a claim after the erasure fails with 23503.

### Unit tests

`MemoryIdempotencyReceipts` (feature `test-support`) keeps receipts in memory. `begin` opens a
transaction, and dropping it without `commit` rolls back. It does not wait for a parallel request but
answers `idempotency_key_in_progress` at once. A service that is generic over `IdempotencyReceipts`
runs on both. The port and its types need one of the two features.

## Outbound retries

`classify_http_status` turns an upstream response into a `RetryClass` so every outbound client in the
process shares one policy: `RetryAfter(duration)` when the upstream named a delay, `RateLimited` when
it did not, `Unavailable`, `Timeout`, `Revoked` for a rejected credential, and `Permanent`.

`Revoked` is separate from `Permanent` because the recovery differs. A revoked credential needs
re-authorization, and retrying it burns quota against an endpoint that will keep saying no.
`425 Too Early` is `Unavailable`: RFC 8470 section 5.2 lets a client retry once the request is no
longer sent as early data. `retry_after_from_headers` parses both the delay-seconds and HTTP-date
forms.

Every `5xx`, including `500`, `502`, `503`, and `504`, becomes `RetryAfter` when a retry
header supplies a valid delay. Without one, `504` stays `Timeout` and other `5xx` stay
`Unavailable`. `429` uses `RetryAfter` with a usable delay and `RateLimited` otherwise.

`401` and `403` are `Revoked` by default. For APIs such as GitHub, pass
`RetryHeaderOptions::default().with_forbidden_rate_limit()` to `classify_http_status_with_options`.
A `403` with a usable `Retry-After` or configured vendor retry header becomes `RetryAfter`.
Otherwise, `x-ratelimit-remaining: 0` uses `x-ratelimit-reset` as a Unix epoch in seconds,
or gives `RateLimited` without a usable reset. Past resets give a zero delay. Other `403`
responses and all `401` responses stay `Revoked`. Use `classify_http_status_with_options_at`
to supply the reference time in tests.

The delay is uncapped by default, so the classifier reports what the upstream sent. A worker that
honors `Retry-After: 86400` sleeps for a day, so a client that schedules its own retries sets a
cap. Delays above it are clamped to it:

```rust
use std::time::Duration;

use axum::http::{HeaderMap, HeaderValue, StatusCode, header::RETRY_AFTER};
use baukit_http::{RetryClass, RetryHeaderOptions, classify_http_status_with_options};

let mut headers = HeaderMap::new();
headers.insert(RETRY_AFTER, HeaderValue::from_static("86400"));
let options = RetryHeaderOptions::default().with_max_retry_after(Duration::from_secs(300));
assert_eq!(
    classify_http_status_with_options(StatusCode::SERVICE_UNAVAILABLE, &headers, options),
    RetryClass::RetryAfter(Duration::from_secs(300))
);
```

`baukit_egress::GuardedClient` applies a 300 second cap by default.

## Scope

The crate owns the lifecycle around your handlers, not the handlers. No business logic, no
persistence, no authentication; `baukit-auth` layers that on top.
