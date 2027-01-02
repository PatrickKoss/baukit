# Changelog

All notable changes to `baukit-http` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

### Added

- `count_webhooks`, `count_webhooks_by` and `webhook_requests_total` count incoming webhooks by sender, status and outcome.
- `RetryClass::outcome` maps a retry class to its webhook outcome label.

### Changed

- The `http.request` span has kind `server`.

## [0.53.0] - 2026-12-29

### Added

- `ApiError::with_cause` keeps the error behind any answer for the log line of the response. `ApiError::unavailable(delay).with_cause(error)` writes one ERROR line with the source location of the caller, the messages of the error and its sources, and the SQLSTATE of a database error.
- `erased(handler)` returns an `ErasedHandler<S>`, a route handler without the type of the function behind it. The compiler then checks axum's wrapping once per state type and not once per handler, which can shorten the build of a backend with many handlers that are generic over their ports. Extractors, answers and cancellation do not change. Each request pays for one more allocation and one more dynamic call.

### Changed

- `ApiError::new` with the status 503 writes the log line `request answered as unavailable`, like `ApiError::unavailable`. The line has the field `code`.
- The log line of `ApiError::internal` has the field `code` and shows the SQLSTATE, table and constraint of a database error instead of its message, which can hold values of a row.

### Fixed

- `ApiError::unauthenticated()` and `ApiError::unauthorized()` send `WWW-Authenticate: Bearer`, as HTTP requires for a 401 and the OpenAPI document promises. `with_header` replaces the challenge.

## [0.52.0] - 2026-12-25

### Breaking

- A `match` on `IdempotencyError` without a wildcard needs an arm for the new variant `Expired`.

### Added

- `IdempotencyReceipts` stores the answer of a keyed write in the transaction that applies its effect. A repeat with the same key and body gets the stored answer, the same key with another body gets 409 `idempotency_key_reused`, and a claim that waits longer than 5 seconds for a parallel request gets 409 `idempotency_key_in_progress`. `PostgresIdempotencyReceipts` (feature `idempotency-postgres`) is the adapter, and `POSTGRES_IDEMPOTENCY_RECEIPTS_MIGRATION_SQL` its table. `MemoryIdempotencyReceipts` (feature `test-support`) is the fake for unit tests. The README shows how a handler uses them.
- `IdempotencyError::Expired`, 409 `idempotency_key_expired`: the server knows the key but no longer has its answer. A receipt answers for 24 hours and then refuses its key for 30 more days, so a late retry does not apply the effect a second time. `ReceiptRetention` changes both.
- `idempotency_purges` for the maintenance run and `erase_owner_idempotency_receipts` for the erasure of an account.

## [0.51.4] - 2026-12-23

### Fixed

- A decimal with 16 or 17 digits keeps its exact value when it is read from a JSON request body. Before, a build without `baukit-test` could read it one step off.

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

## [0.51.0] - 2026-12-18

## [0.50.0] - 2026-12-17

## [0.49.3] - 2026-12-17

## [0.49.2] - 2026-12-16

## [0.49.1] - 2026-12-16

## [0.49.0] - 2026-12-15

## [0.48.0] - 2026-12-14

- A response from `ApiError::unavailable` logs `request answered as unavailable` at `warn`, with the source location of the caller and the retry delay. Before, such a 503 left no log line. Shed requests stay at `debug` and in their metric.
- `refuse_nul()` is a layer that answers `400 validation_failed` when the path, the query or the JSON body of `ApiJson` holds a NUL character. PostgreSQL cannot store it, so such a request failed in the database. The layer never reads a body itself. A route that accepts the character in its body adds `Extension(NulInJson::Allowed)`.

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

### Added

- `ApiError::service_wide` marks a `503` as an outage of every route with the header `x-baukit-unavailable-scope: service`, and CORS exposes it. The answer without a free concurrency permit has it. `@baukit/api-runtime` holds back the whole origin only for a marked `503`, so add it to the `503` of your database. See "Upgrading 0.46 to 0.47" in `docs/migrations/README.md`.

## [0.46.0] - 2026-12-14

- Breaking: `ApiError::rate_limited(retry_after)` takes the wait and sends it as `Retry-After`, rounded up to whole seconds and at least 1. Before, the answer had no `Retry-After` unless the caller added it. See `docs/migrations/rate-limited-retry-after.md`.
- The capture layer writes the readings of a `baukit_core::capture::CapturedClock` into the cassette.

## [0.45.0] - 2026-12-13

## [0.44.0] - 2026-12-12

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

## [0.42.0] - 2026-12-11

- A request answered with a 5xx sets `otel.status_code = ERROR` on its span, so the collector's tail sampling keeps the trace. 4xx responses leave the status unset.

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

## [0.37.0] - 2026-12-03

- `ApiError::internal` logs its cause with the whole `source()` chain (`loading the item failed: connection refused`) in the one `request failed with an internal error` ERROR line, instead of the outermost message only. A test drives a failing request through handler, service and adapter spans that use `err(level = "warn")` and checks that it writes exactly one ERROR event.
- `client_telemetry_router` relays client error reports posted as OTLP/HTTP JSON logs to
  `/telemetry/v1/logs`. It caps the body at 16 KiB and the batch at 20 records, keeps only the
  allowlisted attributes and writes one `client error` line per report with its `trace_id`.

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

- The request middleware writes one `request completed` access line per request with the method, the
  `route` template, the status and `duration_seconds`. It runs inside the request span, so the JSON
  line also carries `request_id`, `trace_id` and `span_id`.

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

- The request lifecycle scopes the request id for `baukit_telemetry::current_request_id`, so jobs enqueued in a handler record it.

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

## [0.33.0] - 2026-11-28

## [0.32.0] - 2026-11-27

- The lifecycle middleware sets a request deadline (start plus `request_timeout`), and `route_timeout` tightens it. `current_deadline()` reads it; `baukit-egress` caps outbound timeouts with it.
- New `ApiError::unavailable(retry_after)` returns `503 unavailable` with `Retry-After`, rounded up to whole seconds with a floor of 1 second.
- Overload no longer queues without bound. A request that gets no concurrency permit within `HttpOptions::with_queue_timeout` (default 1 s) is shed with `503` and `Retry-After: 1`, and counted in `http_requests_shed_total{reason="concurrency"}` (`HTTP_REQUESTS_SHED_TOTAL`). Shed requests are logged at debug level.
- New `route_timeout(duration)` layer (`RouteTimeoutLayer`, `RouteTimeout`) tightens the timeout of a single route inside the global request timeout and answers the standard `504 request_timeout`.
- `Deadline` is re-exported from `baukit-resilience`.

## [0.31.0] - 2026-11-26

### Changed

- CORS origins must be `https://host[:port]` with no path, query or user info. `null` is rejected. `http://` is accepted for `localhost`, `127.0.0.1` and `[::1]` everywhere, and for any host only through `HttpOptions::from_config_in(config, DeploymentEnvironment::Local)`. `from_config` behaves like a non-local environment.
- A client `X-Request-ID` is kept only when it is 1 to `MAX_REQUEST_ID_BYTES` (128) bytes of `[A-Za-z0-9._-]`. Anything else gets a fresh UUID.
- `RevisionEtag` prefixes may not end in a digit, because `"v1" + 2` and `"v" + 12` both format as `"v12"`. See [docs/migrations/boundary-hardening.md](../../../docs/migrations/boundary-hardening.md).

## [0.30.6] - 2026-11-26

## [0.30.5] - 2026-11-26

## [0.30.4] - 2026-11-25

## [0.30.3] - 2026-11-24

## [0.30.2] - 2026-11-24

## [0.30.1] - 2026-11-24

## [0.30.0] - 2026-11-23

## [0.29.0] - 2026-11-23

## [0.28.8] - 2026-11-22

## [0.28.7] - 2026-11-22

## [0.28.6] - 2026-11-22

## [0.28.5] - 2026-11-22

## [0.28.4] - 2026-11-19

## [0.28.3] - 2026-11-19

## [0.28.2] - 2026-11-18

## [0.28.1] - 2026-11-18

## [0.28.0] - 2026-11-17

## [0.27.4] - 2026-11-17

## [0.27.3] - 2026-11-17

## [0.27.2] - 2026-11-17

## [0.27.1] - 2026-11-17

## [0.27.0] - 2026-11-17

## [0.26.7] - 2026-11-17

## [0.26.6] - 2026-11-17

## [0.26.5] - 2026-11-17

## [0.26.4] - 2026-11-16

## [0.26.3] - 2026-11-16

## [0.26.2] - 2026-11-16

## [0.26.1] - 2026-11-16

## [0.26.0] - 2026-11-16

## [0.25.2] - 2026-11-13

## [0.25.1] - 2026-11-13

## [0.25.0] - 2026-11-13

## [0.24.0] - 2026-11-12

## [0.23.0] - 2026-11-12

## [0.22.0] - 2026-11-11

## [0.21.0] - 2026-11-10

## [0.20.0] - 2026-11-10

## [0.19.2] - 2026-11-08

## [0.19.1] - 2026-11-08

## [0.19.0] - 2026-11-07

- `layers()` adds `SecurityHeadersLayer` outermost: `nosniff`, `Referrer-Policy: no-referrer`, `X-Frame-Options: DENY` and `Content-Security-Policy: default-src 'none'; frame-ancestors 'none'` on every response unless the handler set them; `Cache-Control: no-store` on `/auth/session/*` and on requests with `Authorization`.
- `HttpOptions::with_hsts(max_age)` sends `Strict-Transport-Security`, never for a loopback `Host`.
- `HttpOptions::from_config` maps `HttpConfig::hsts_max_age`, so deployed environments send HSTS unless `http.hsts_max_age = 0`.
- The default CORS allowed request headers include `x-baukit-session` (`X_BAUKIT_SESSION`), the browser session CSRF header (ADR 0006).

## [0.18.3] - 2026-11-07

- The default CORS allowed request headers include `x-organization-id` (`X_ORGANIZATION_ID`), which `baukit-suite`'s organization plan subject reads from browsers (BK30).

## [0.18.2] - 2026-11-06

## [0.18.1] - 2026-11-05

## [0.18.0] - 2026-11-05

## [0.17.1] - 2026-11-03

## [0.17.0] - 2026-11-02

## [0.16.0] - 2026-11-02

## [0.15.0] - 2026-11-02

## [0.14.1] - 2026-11-01

## [0.14.0] - 2026-11-01

- Breaking: `JsonRejectionMode`, `HttpOptions::with_json_rejection_code` and the single-code `json_rejection_code()` are gone. `HttpOptions` always classifies JSON body rejections, and `json_rejection_codes()` returns `&JsonRejectionCodes`. Without configured codes `ApiJson` now answers `400 invalid_json`, `413 payload_too_large`, `415 unsupported_media_type` and `422 validation_failed`. Products that called `with_json_rejection_code` use `with_json_rejection_codes` or the defaults. The train takes a minor bump.

## [0.13.0] - 2026-10-31

## [0.12.2] - 2026-10-31

## [0.12.1] - 2026-10-31

## [0.12.0] - 2026-10-30

## [0.11.3] - 2026-10-28

## [0.11.2] - 2026-10-28

## [0.11.1] - 2026-10-24

## [0.11.0] - 2026-10-22

## [0.10.32] - 2026-10-21

## [0.10.31] - 2026-10-20

- Release the coordinated baukit 0.10.31 train.

## [0.10.30] - 2026-10-20

- Release the coordinated baukit 0.10.30 train.

## [0.10.29] - 2026-10-15

## [0.10.28] - 2026-10-14

## [0.10.27] - 2026-10-14

## [0.10.26] - 2026-10-13

## [0.10.25] - 2026-10-13

## [0.10.24] - 2026-10-13

### Changed

- Every `5xx` response with a valid `Retry-After` now classifies as `RetryAfter`,
  including `504`. Delta-seconds and HTTP dates respect the configured delay cap.
  Without a usable delay, `504` stays `Timeout` and other `5xx` stay `Unavailable`.
  `401` and `403` keep their existing behavior.

## [0.10.23] - 2026-10-12

## [0.10.22] - 2026-10-12

## [0.10.21] - 2026-10-12

## [0.10.20] - 2026-10-12

## [0.10.19] - 2026-10-11

## [0.10.18] - 2026-10-11

## [0.10.17] - 2026-10-11

## [0.10.16] - 2026-10-11

## [0.10.15] - 2026-10-11

## [0.10.14] - 2026-10-11

## [0.10.13] - 2026-10-10

## [0.10.12] - 2026-10-10

## [0.10.11] - 2026-10-10

### Added

- `RetryHeaderOptions::with_forbidden_rate_limit` opts in to retryable `403` rate limits.
  Usable retry headers give `RetryAfter`. Otherwise, `x-ratelimit-remaining: 0` gives
  `RetryAfter` for a valid `x-ratelimit-reset` epoch, or `RateLimited` without one.
  Past resets give zero delay, and all delays respect `max_retry_after`.
  The default policy and `401` classification stay unchanged.
- `classify_http_status_with_options_at` accepts a reference time for HTTP dates and reset epochs.

## [0.10.10] - 2026-10-10

## [0.10.9] - 2026-10-10

## [0.10.8] - 2026-10-09

## [0.10.7] - 2026-10-09

## [0.10.6] - 2026-10-09

## [0.10.5] - 2026-10-08

## [0.10.4] - 2026-10-08

## [0.10.3] - 2026-10-08

## [0.10.2] - 2026-10-08

## [0.10.1] - 2026-10-08

## [0.10.0] - 2026-10-08

## [0.9.0] - 2026-10-07

## [0.8.0] - 2026-10-07

## [0.7.4] - 2026-10-06

## [0.7.3] - 2026-10-05

## [0.7.2] - 2026-10-04

## [0.7.1] - 2026-10-04

## [0.7.0] - 2026-10-04

### Changed

- Use caret requirements for third-party Rust dependencies so products can take compatible
  updates. Keep Baukit crate versions exact.

## [0.6.0] - 2026-10-02

## [0.5.2] - 2026-09-30

## [0.5.1] - 2026-09-29

## [0.5.0] - 2026-09-28

### Added

- `HttpOptions::with_additional_exposed_headers` adds response headers to the CORS exposed set,
  next to `with_additional_allowed_headers`. Invalid names return
  `HttpOptionsError::InvalidHeaderName` and duplicates are ignored.
- `ResponseCachePolicy` and `HttpOptions::with_response_cache_policy` control the default
  `Cache-Control` header. `ResponseCachePolicy::HandlerOwned` turns the default off.
- Strong-ETag revision preconditions. `RevisionEtag` formats `"<prefix><revision>"` ETags and
  parses exactly one strong `If-Match` validator through `required_if_match` or
  `optional_if_match`. `Revision` holds a revision in `0..=i64::MAX`. `InvalidIfMatch` names each
  rejected form: repeated header, empty, non-ASCII, `*`, weak, list, malformed, prefix mismatch,
  non-canonical revision, and out-of-range revision. `PreconditionError` converts into `ApiError`
  as 428 `precondition_required`, 400 `invalid_if_match` with `details.reason`, or 412
  `precondition_failed` with `details.currentRevision` when the stored revision is known.
  `ensure_current_revision` builds the 412 from an expected and a current revision.
  `RevisionOutOfRange` converts into a 500. Shared vectors live in
  `fixtures/etag-preconditions/vectors-v1.json`.
- `Idempotency-Key` parsing. `IdempotencyKeyRule::new(min, max)` and `try_new` set per-route
  bounds up to `MAX_IDEMPOTENCY_KEY_BYTES` (255) over visible ASCII, and `required` or `optional`
  read the header from a `HeaderMap`. `IdempotencyKey` hides its value from `Debug`.
  `InvalidIdempotencyKey` names each rejected form: repeated header, empty, invalid character, too
  short, and too long. `IdempotencyError` converts into `ApiError` as 400
  `idempotency_key_required`, 400 `invalid_idempotency_key` with `details.reason`, 409
  `idempotency_key_reused`, or 409 `idempotency_key_in_progress`. `IDEMPOTENCY_KEY` and the four
  code constants are exported.
- `RetryHeaderOptions::with_max_retry_after` clamps parsed `Retry-After` and vendor delays to a
  maximum. The default stays uncapped, so `classify_http_status` still reports what the upstream
  sent.

### Changed

- Breaking: the default CORS exposed set now also contains `Retry-After`, `RateLimit-Limit`,
  `RateLimit-Remaining`, and `RateLimit-Reset`, the headers `baukit-ratelimit` emits. Browsers can
  read them on responses that pass through `finalize` or `layers`.
- Breaking: every response from `finalize` or `layers` gets `Cache-Control: private, no-store`
  unless the handler or an inner layer already set `Cache-Control`. This includes error, timeout,
  panic, 404, and preflight responses. Set `ResponseCachePolicy::HandlerOwned` to keep the previous
  behavior.
- Breaking: the default CORS exposed set now also contains `ETag` and `Location`, and the default
  allowed request headers now contain `If-Match`.
- Breaking: the default allowed request headers now contain `Idempotency-Key`.
- The `HttpOptionsError::InvalidHeaderName` message now reads `invalid CORS header name`, because
  it covers exposed headers too.
- `baukit-http` depends on `baukit-core` with the `pagination` feature and no longer depends on
  `base64` or `ring` directly.
- Break: the error envelope field `request_id` is now `requestId`, through the re-exported
  `ErrorBody`. This covers every `ApiError`, extractor rejection, timeout, panic, body-limit,
  404, and 405 response.
- Break: the `RequestLocale` rejection detail key `accept_language` is now `acceptLanguage`.
- Break: `Page` responses carry `nextCursor` instead of `next_cursor`, through `baukit-core`.
- Break: `classify_http_status` maps `425 Too Early` to `RetryClass::Unavailable` instead of
  `Permanent`, so it is retryable. RFC 8470 section 5.2 lets a client retry once the request is no
  longer sent as early data.

### Removed

- Breaking: the `pagination` module and the root re-exports of `Cursor`, `Page`, `PageKey`,
  `PageParams`, `PaginationError`, `DEFAULT_PAGE_LIMIT`, and `MAX_PAGE_LIMIT`. They moved to
  `baukit_core::pagination` with no re-export at the old path. `From<PaginationError> for ApiError`
  stays in this crate.

### Migration

- Add `baukit-core` with `features = ["pagination"]` to every crate that imports the pagination
  types, and replace `baukit_http::{Cursor, Page, ...}` and `baukit_http::pagination::...` with
  `baukit_core::pagination::...`.
- Delete product middleware that overwrites `Access-Control-Expose-Headers` to add `Retry-After`
  or `RateLimit-*`. Pass any other product headers to `with_additional_exposed_headers`.
- Delete product middleware that sets `Cache-Control: private, no-store` or `no-store` on every
  response. Routes that need a different policy set `Cache-Control` in the handler, which wins.
- Apply `finalize` after authentication and rate-limit layers so their rejections carry CORS
  headers.
- Remove `etag`, `location`, and `if-match` from product `with_additional_exposed_headers` and
  `with_additional_allowed_headers` calls; duplicates are ignored, so leaving them is harmless.
- Replace product `If-Match` parsers and ETag formatters with `RevisionEtag`, keeping the product's
  prefix. Clients see 400 `invalid_if_match`, 412 `precondition_failed`, and 428
  `precondition_required` in place of product-specific codes.
- Remove `idempotency-key` from product `with_additional_allowed_headers` calls. Replace product
  `Idempotency-Key` parsers with an `IdempotencyKeyRule` whose bounds keep every key clients send
  today, and map key reuse to `IdempotencyError::Reused`. Clients see 400
  `idempotency_key_required`, 400 `invalid_idempotency_key`, and 409 `idempotency_key_reused` in
  place of product-specific codes.
- Clients that stop on `RetryClass::Permanent` now retry a `425`. Clients that schedule their own
  retries from `RetryClass::RetryAfter` should set `with_max_retry_after`.

## [0.4.0] - 2026-09-12

## [0.3.0] - 2026-09-04

### Added

- `RequestLocale` selects from a product-owned locale set using a percent-decoded query override or
  quality-weighted `Accept-Language`. Configuration fixes the fallback and query rule. Malformed,
  duplicate override, unsupported explicit, and oversized inputs return stable validation errors.
- `JsonRejectionCodes` and `HttpOptions::with_json_rejection_codes` preserve JSON rejection classes.
  Oversized bodies return 413, missing or invalid content types return 415, malformed JSON returns
  400, and data-shape errors return 422. Responses contain fixed safe text without submitted body or
  parser details.

### Compatibility

- Request locale extraction is additive. Existing handlers retain their current behavior until they
  put `RequestLocaleConfig` in Axum state and use the extractor.
- `HttpOptions::default()` and `with_json_rejection_code` retain the previous single-code 400
  response for `ApiJson<T>` rejections during this release cycle. See the README migration section
  before opting into class-specific responses.

## [0.2.1] - 2026-09-03

## [0.2.0] - 2026-09-03

## [0.1.2] - 2026-09-01

### Fixed

- `ApiError` stores response headers behind a lazily allocated box so the type stays at 104 bytes and
  does not trigger `clippy::result_large_err` in consumers that return `Result<_, ApiError>`.

## [0.1.1] - 2026-09-01

### Added

- `ApiError::with_header` and `ApiError::with_retry_after` add response headers while preserving the
  standard error envelope.

## [0.1.0] - 2026-08-25

### Added

- First public release of `baukit-http`.
