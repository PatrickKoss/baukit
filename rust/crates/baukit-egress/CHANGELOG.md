# Changelog

All notable changes to `baukit-egress` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

### Added

- `UnguardedCalls` counts calls of a library that opens its own connection, such as an SMTP client, in `egress_requests_total`.

### Changed

- The `egress.request` span has kind `client`, also for gRPC calls and tunnels.

## [0.53.0] - 2026-12-29

## [0.52.0] - 2026-12-25

### Added

- `EgressOptions::with_named_host(&url)` lets telemetry name the host of a URL from your configuration. It does not widen what the client may reach. `named_hosts()` returns the names.
- The gauge `egress_destination_info{destination, server_address}` is always 1 and lists the named hosts of each client. After 20 hosts for one client the rest count as `other`.

### Changed

- The `egress.request` span has `server.address` and `server.port` only for a host that the options of the client list: an `AllowedEndpoint` from `new` or `from_url`, an entry of `with_host_allowlist`, or a host of `with_named_host`. Every other host is `user-chosen` without a port. Before, the span named every host and port, also one that a user typed. An endpoint of a tenant and `BAUKIT_EGRESS_ALLOWED_HOSTS` name nothing. See `docs/migrations/egress-host-names.md`.
- The `Debug` output of `EgressError`, `EgressRequest`, `AllowedEndpoint` and `GuardedGrpcChannel` and the debug log of a failed DNS lookup no longer show such a host. `EgressError` prints no dialed address and no header values.
- When the message of a transport error contains such a host, a fixed text replaces the cause of `EgressError::Transport`. A downcast of that cause to `reqwest::Error` then finds nothing.

## [0.51.4] - 2026-12-23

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

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

## [0.46.0] - 2026-12-14

## [0.45.0] - 2026-12-13

- The `grpc` feature adds `GuardedGrpcChannel`, a gRPC channel over TCP for generated `tonic` clients. Every connection and reconnect resolves and checks the host like `GuardedClient`. Calls get the request timeout, the circuit breaker, the in-flight cap, an `egress.request` span and an `egress_requests_total` sample. `streaming()` returns a channel for calls that outlive the request timeout, and `with_client_identity_pem` presents a client certificate. A dropped call has the new `outcome` label `canceled`. The feature turns on HTTP/2 in `reqwest`.
- Breaking: `UnrecordedReason` has the new variant `Grpc`, for a gRPC call under a cassette transport.
- `Debug` of `EgressResponse` shows the status, the header names and the body length. It printed the body and header values, so a logged token response contained the tokens.

## [0.44.0] - 2026-12-12

- `GuardedConnector::connect_tunnel` resolves, checks and dials a destination and returns the TCP stream, for a proxy that forwards `CONNECT` traffic. It uses the same allowlists, address policy, DNS pinning, circuit breaker and `egress.request` span as `GuardedClient`. Under a cassette transport it fails with `EgressError::Unrecorded` and the new reason `UnrecordedReason::Tunnel`.
- The `unix-socket` feature adds `UnixSocketChannel`, a gRPC channel to a daemon's unix-domain socket.

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

- The address tables of the egress policy are exported to `fixtures/egress/generated-v1.json`, and the `policy-smt` gate step proves with Z3 that only `AllowPrivate` and operator endpoints reach private, loopback, shared or link-local space, including IPv4-mapped and NAT64 forms.

## [0.42.0] - 2026-12-11

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

- `BAUKIT_EGRESS_ALLOWED_HOSTS` limits every `GuardedClient` in the process to the listed hosts. An empty or malformed value stops the client from building. `EgressOptions::with_host_allowlist` sets a list for one client. Refused URLs return `DestinationRejection::Host`.

## [0.37.0] - 2026-12-03

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

- Zero registration uses `increment(0)` and runs on every construction, with no process-wide guard.

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

- Every outbound request carries `traceparent` and `tracestate` for its `egress.request` span, replacing any the caller set.

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

- Breaking: `Resolver` is `Send + Sync + 'static` and `resolve` returns `impl Future + Send`. `ResolveFuture` is removed. `GuardedClient::with_resolver` takes `impl Resolver` and `resolve_destination` takes `&impl Resolver`, so an `Arc<dyn Resolver>` no longer works. `Resolver` is implemented for `Arc<R>`. See `docs/migrations/generic-ports.md`.

## [0.33.0] - 2026-11-28

### Fixed

- `egress_requests_total` and `egress_request_duration_seconds` are in a scrape from `GuardedClient` construction, with one zero series per `destination` and no `status` or `outcome`.
- A `Retry-After: 0` on a `429` or `5xx` counts as a breaker failure instead of a zero hold, so a destination that answers every call that way opens the circuit.

## [0.32.0] - 2026-11-27

- Breaking: `GuardedClient::new` and `GuardedClient::with_resolver` take a destination name first. It labels the new `egress_*` metrics.
- A circuit breaker per `(scheme, host, port)` is on by default (`with_circuit_breaker`, `without_circuit_breaker`), with `EgressError::CircuitOpen`. `429` and `5xx` with `Retry-After` hold the circuit for that delay.
- `with_max_in_flight` caps requests in flight per `(scheme, host, port)` (default 32), with `EgressError::Saturated`.
- The request timeout is capped by the `baukit_resilience::deadline` of the inbound request, and fails fast below 50 ms. A timeout under that deadline counts against the breaker when the time left was at least half the client's request timeout, and is ignored below that.
- New metrics `egress_requests_total`, `egress_request_duration_seconds`, `egress_circuit_state` and `egress_circuit_transitions_total`.

## [0.31.0] - 2026-11-26

### Added

- `EndpointOrigin` and `AllowedEndpoint::tenant` / `tenant_from_url` for endpoints a tenant configures. A tenant endpoint only reaches public addresses, so a tenant webhook URL whose DNS answer is loopback or private fails. `AllowedEndpoint::new` and `from_url` keep the operator-internal behaviour.

### Changed

- Azure WireServer `168.63.129.16` is denied under every policy, including operator-internal endpoints. See [docs/migrations/boundary-hardening.md](../../../docs/migrations/boundary-hardening.md).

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

### Added

- `EgressOptions::with_error_headers` keeps the named response headers on `EgressError::Status` in the new `headers` field, so a registry client can read the `WWW-Authenticate` challenge of a `401` and fetch a Bearer token through the guard. Nothing is kept unless listed, and values over `MAX_ERROR_HEADER_VALUE_BYTES` (4096) are dropped. Invalid names fail with `EgressOptionsError::InvalidErrorHeaderName`.

### Changed

- `EgressError::Status` has a new `headers` field. Code that builds or fully destructures the variant adds it or uses `..`.

## [0.19.2] - 2026-11-08

### Added

- `EgressOptions::with_retry_after_headers` reads vendor rate-limit delays such as `fitbit-rate-limit-reset`, `x-ratelimit-reset` and `ratelimit-reset` before `Retry-After`, clamped to `max_retry_after`. `with_retry_after_first_field` parses only the first comma-separated field, as Polar sends it. Invalid names fail with `EgressOptionsError::InvalidRetryHeaderName`.
- `EgressOptions::with_extra_root_certificates_pem` trusts extra root certificates, for example a bank's private CA, on top of the built-in roots. Malformed or empty PEM fails with `EgressOptionsError::InvalidRootCertificate`.

## [0.19.1] - 2026-11-08

## [0.19.0] - 2026-11-07

### Added

- `AllowedEndpoint::from_url` allows exactly the scheme, host and effective port of a configured URL.

## [0.18.3] - 2026-11-07

## [0.18.2] - 2026-11-06

## [0.18.1] - 2026-11-05

## [0.18.0] - 2026-11-05

## [0.17.1] - 2026-11-03

## [0.17.0] - 2026-11-02

## [0.16.0] - 2026-11-02

## [0.15.0] - 2026-11-02

## [0.14.1] - 2026-11-01

## [0.14.0] - 2026-11-01

## [0.13.0] - 2026-10-31

## [0.12.2] - 2026-10-31

## [0.12.1] - 2026-10-31

## [0.12.0] - 2026-10-30

## [0.11.3] - 2026-10-28

## [0.11.2] - 2026-10-28

## [0.11.1] - 2026-10-24

## [0.11.0] - 2026-10-22

### Added

- Add `GuardedClient::execute_stream` and `EgressStreamResponse` with `status`,
  `headers` and chunked reads. Both response modes share the guarded send path,
  request tracing, timeouts and byte limits.
- Add `AllowedEndpoint`, `AllowedEndpointError` and `AddressPolicy::OnlyEndpoint`
  for an exact scheme, host and effective port. The HTTP flag selects HTTP only
  when true and HTTPS only when false.
- Add `AddressPolicy::PublicHttp` and `EgressOptions::with_redirect_responses`.
  Opted-in redirects return status and headers with an empty body and are never
  followed. Defaults still require public HTTPS and reject redirects.

### Fixed

- Block metadata addresses `100.100.100.200` and `fd20:ce::254` under every
  policy, including IPv4-mapped and well-known NAT64 forms where applicable.
- Give timeout tests time to receive headers under concurrent workspace load,
  while keeping a short bound on reads after the streaming deadline expires.

### Breaking

- `AddressPolicy` gains `PublicHttp` and `OnlyEndpoint`.
  `DestinationRejection` gains `Endpoint`. Both enums are now
  `#[non_exhaustive]`; downstream matches need a fallback arm. This requires
  a minor release during 0.x.

## [0.10.32] - 2026-10-21

## [0.10.31] - 2026-10-20

- Release the coordinated baukit 0.10.31 train.

## [0.10.30] - 2026-10-20

- Release the coordinated baukit 0.10.30 train.

## [0.10.29] - 2026-10-15

## [0.10.28] - 2026-10-14

## [0.10.27] - 2026-10-14

### Added

- `PrivateNetwork` constructs and parses CIDR networks inside private or shared
  address space. `PrivateNetworkError` reports invalid notation, prefixes,
  host bits, ranges, mapped IPv6 input, and empty lists without echoing input.
- `PrivateNetworks` holds a non-empty network list. `AddressPolicy::AllowPrivate`
  permits HTTPS to public and listed addresses and plain HTTP to listed addresses
  only. Every DNS answer must pass. Cloud metadata and private NAT64 answers stay
  blocked. IPv4-mapped answers match listed IPv4 networks and connect as IPv4.

### Changed

- Breaking: `AddressPolicy` and `EgressOptions` implement `Clone`, but no longer
  `Copy`. Policy methods borrow `self`. `EgressOptions::policy()` returns
  `&AddressPolicy`. `validate_destination` and `resolve_destination` take
  `&AddressPolicy`.
- Breaking: `EgressOptions::with_policy`, `with_max_response_bytes`,
  `with_error_body_limit`, and `with_max_retry_after` are no longer `const`.

## [0.10.26] - 2026-10-13

## [0.10.25] - 2026-10-13

## [0.10.24] - 2026-10-13

### Fixed

- Failed or timed-out error body reads preserve the HTTP status and retry class,
  including the capped `Retry-After` delay, and return no captured body.

### Added

- `EgressOptions::with_error_body_limit(bytes)` captures bounded non-`2xx` bodies.
  It is off by default. The limit must be nonzero and no larger than `max_response_bytes`.
  Reads use the existing request timeout and stop at the limit without a size error.
- `ErrorBody` exposes `bytes()`, `truncated()`, `content_type()`, and `problem_code()`.
  The code comes from the shared Baukit error envelope. `EgressError::error_body()`
  returns the captured body. `Display` omits bodies; `Debug` shows only their length,
  truncation flag, and problem code. Failure telemetry logs the code without raw bytes.

### Changed

- Breaking: `EgressError::Status` adds `body: Option<ErrorBody>`. Add `..` to matches
  that only need `status` and `class`.
- Every `5xx` with a valid `Retry-After` now carries `RetryAfter`, capped by
  `max_retry_after`. Without a usable header, `504` stays `Timeout` and other `5xx`
  stay `Unavailable`.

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

- `EgressOptions::with_forbidden_rate_limit` opts in to retryable `403` rate limits,
  and `forbidden_rate_limit` reports whether it is enabled. `GuardedClient` recognizes
  usable retry headers or `x-ratelimit-remaining: 0` with an optional reset epoch.
  Delays respect `max_retry_after`. Other `403` responses and all `401` responses stay
  revoked. The option is off by default.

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

### Changed

- Moved to reqwest 0.13 with its `rustls` backend. HTTPS clients now verify servers against the
  operating system's trust store through rustls-platform-verifier instead of the bundled
  webpki roots, so a container image needs CA certificates (distroless `cc` ships them). The
  TLS crypto provider is aws-lc-rs instead of ring.

## [0.5.2] - 2026-09-30

### Added

- `ResponseBody` and `EgressRequest::with_response_body`. `ResponseBody::Discard`
  drops a `2xx` body unread, so a webhook receiver that answers `2xx` with a body
  above `max_response_bytes` counts as delivered instead of failing with the
  permanent `ResponseTooLarge`. `ResponseBody::Read` stays the default.
- `AddressPolicy::permits_plain_http(address)`.
- `fixtures/egress/address-policy-v1.json` gains five plain-http literal cases.

### Breaking

- Under `AddressPolicy::AllowLoopback`, plain `http` reaches loopback
  addresses only. An `http` URL with a non-loopback literal, or a host name
  with any non-loopback answer, fails with
  `EgressError::Destination(DestinationRejection::Scheme)` before a
  connection. Before, the policy turned off https-only for every host. Local
  development setups that sent `http` to a non-loopback host must use `https`
  or a loopback address.
- `EgressRequest`'s `Debug` output adds the `response_body` field.

## [0.5.1] - 2026-09-29

## [0.5.0] - 2026-09-28

### Added

- First release of `baukit-egress`, a guarded outbound HTTP client for
  destinations that users supply.
- `GuardedClient` resolves through the `Resolver` port, rejects the lookup when
  any answer fails the `AddressPolicy`, connects only to the checked answers,
  never follows redirects, ignores proxy settings, and bounds the lookup, the
  connect, the request, and the response body. `EgressRequest` and
  `EgressResponse` carry the request and the read body.
- `AddressPolicy` with `PublicOnly` and `AllowLoopback`, and
  `is_public_address`, following the IANA special-purpose registries. IPv4-mapped
  addresses and `64:ff9b::/96` are judged by their embedded IPv4 address.
- `Resolver`, `ResolveFuture`, `ResolveError`, `SystemResolver`,
  `StaticResolver`, and `resolve_destination`.
- `validate_destination` checks scheme, user info, fragment, host, and address
  literals without a lookup.
- `EgressError` with `code()`, `retry_class()`, and `is_retryable()`.
  Non-`2xx` statuses are classified by `baukit_http::classify_http_status`.
  `DestinationRejection` names each refused URL shape. No error carries the URL.
- `EgressOptions` with `EgressOptionsError`: 3 s lookup, 5 s connect, 10 s
  request, and 1 MiB body by default.
- `EgressOptions::with_max_retry_after` and `max_retry_after` cap the
  `Retry-After` delay in `EgressError::Status` at 300 s by default. A zero cap
  returns `EgressOptionsError::ZeroRetryAfterCap`.
- Shared vectors in `fixtures/egress/address-policy-v1.json`.

### Changed

- Break: `425 Too Early` is now `RetryClass::Unavailable`, following
  `baukit_http::classify_http_status`.
- Break: a `Retry-After` delay above the cap is clamped instead of reported
  as sent.
