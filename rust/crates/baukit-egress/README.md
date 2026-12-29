# baukit-egress

`baukit-egress` sends HTTP requests to destinations that users supply, such as
webhook URLs and provider endpoints. A plain client can be pointed at
`169.254.169.254`, a database on the private network, or a host name whose DNS
answer flips to a private address after the check. `GuardedClient` blocks
unapproved addresses and connects only to the DNS answers it checked.

The crate is opt-in. It is not part of the generated backend template and is not
wired into `baukit_config::BaukitConfig`.

```rust,no_run
use baukit_egress::{EgressOptions, EgressRequest, GuardedClient};
# use axum::http::HeaderMap;
# use url::Url;
# async fn example(url: Url, headers: HeaderMap, body: Vec<u8>) -> Result<(), Box<dyn std::error::Error>> {

let client = GuardedClient::new("provider", EgressOptions::default())?;
let response = client
    .execute(EgressRequest::post(url).with_headers(headers).with_body(body))
    .await?;
# let _ = response;
# Ok(())
# }
```

The first argument names the destination for metrics (`hub`, `oidc`, `expo`, a
provider name). It must be a fixed name, never a host or URL.

## What the client enforces

| Check | Behavior |
|---|---|
| Scheme | `https` to allowed addresses. Plain HTTP only where the selected policy explicitly permits it. |
| URL shape | No user info, no fragment, a host is required. |
| Address literals | `https://10.0.0.1/`, `https://[::ffff:127.0.0.1]/` and `https://2130706433/` are checked before any connection. |
| DNS answers | Every answer must pass the policy. One denied answer rejects the lookup. |
| Pinning | The connection uses the answers that passed the check. A new connection runs a new lookup and a new check. |
| Redirects | Never followed. A `3xx` comes back as `EgressError::Status` unless `with_redirect_responses()` returns its status and headers with an empty body. |
| Proxies | `HTTP_PROXY`, `HTTPS_PROXY` and friends are ignored. |
| Time | Separate bounds for the lookup, the TCP and TLS connect, and the whole request including the body. |
| Response size | The body is read in chunks and stops at the limit, with or without `Content-Length`. `ResponseBody::Discard` skips it. |

Defaults are a 3 s lookup, a 5 s connect, a 10 s request, a 1 MiB body, and a
300 s `Retry-After` cap. `EgressOptions` changes them and refuses zero.

`with_retry_after_headers(["fitbit-rate-limit-reset"])` reads vendor delay
headers before `Retry-After`, and `with_retry_after_first_field()` takes the
first field of a list such as Polar's `ratelimit-reset: 30, 3600`.
`with_extra_root_certificates_pem(pem)` trusts a private CA on top of the
built-in roots; the address policy still applies.

## Circuit breaker and in-flight cap

Each `(scheme, host, port)` gets a circuit breaker from `baukit-resilience` and
a cap of 32 requests in flight. Clones of a client share both, and one dead host
does not block the other hosts the same client calls. The breaker is checked
before the DNS lookup, so an open circuit costs nothing.

| Outcome | Breaker |
|---|---|
| `2xx`, or an opted-in redirect | success |
| `Resolve`, `Transport`, `5xx` without `Retry-After` | failure |
| `Timeout`, `504`, `408` | timeout |
| `429` or `5xx` with `Retry-After` | stays open for exactly that delay, not a failure |
| other `4xx`, `Revoked`, `Permanent`, a timeout under a deadline that left less than half the client timeout | ignored |

The outcome is recorded when the headers arrive. A body read that fails later
does not count. `BreakerPolicy::default()` opens at 50% failures over the last
20 calls (at least 10) or after 5 consecutive timeouts, stays open 30 s,
doubles on each failed probe up to 5 min, and admits one probe when half-open.

An open circuit returns `EgressError::CircuitOpen { retry_after }` and a full
cap returns `EgressError::Saturated`; both have `RetryClass::RetryAfter` and
send nothing. `execute` holds its in-flight slot until the body is buffered.
`execute_stream` releases it when it returns, so an open body stream does not
hold a slot.

```rust,ignore
let options = EgressOptions::default()
    .with_circuit_breaker(BreakerPolicy { open_base: Duration::from_secs(10), ..BreakerPolicy::default() })
    .with_max_in_flight(8)?;
let one_shot = EgressOptions::default().without_circuit_breaker();
```

## Request deadline

Inside a request served by `baukit_http::layers`, the handler has a deadline:
its start plus the request timeout, or the route timeout when that is earlier.
The client caps its own timeout with the time left. With less than 50 ms left
it fails with `EgressError::Timeout` without sending anything. The deadline is
never sent to the destination. A timeout under the deadline counts against the
breaker when the time left was at least half the client's own request timeout.
With less, the caller gave the destination too little time to judge it, and the
breaker ignores the timeout. A 5 s route timeout against the default 10 s client
timeout still counts. Tasks spawned by the handler do not inherit it; wrap them in
`baukit_resilience::deadline::scope` to pass it on.

## Metrics

| Metric | Type | Labels |
|---|---|---|
| `egress_requests_total` | counter | `destination`, `status` (`none` without a response), `outcome` |
| `egress_request_duration_seconds` | histogram | `destination` |
| `egress_circuit_state` | gauge | `destination` (worst breaker: 0 closed, 1 half-open, 2 open) |
| `egress_circuit_transitions_total` | counter | `destination`, `to` |
| `egress_destination_info` | gauge, always 1 | `destination`, `server_address` |

`outcome` is one of `success`, `unavailable`, `timeout`, `rate_limited`,
`revoked`, `permanent`, `circuit_open`, `saturated` and `canceled`, which only gRPC
calls and `UnguardedCalls` have. The duration covers requests that were sent, up to the response headers.

### Count a library that opens its own connection

An SMTP client or a vendor SDK often accepts neither an HTTP client nor a stream. Its calls
bypass the guard, and without a counter they look like calls that never happen. Count them in
the adapter that owns the library:

```rust,no_run
use baukit_egress::UnguardedCalls;
use baukit_http::RetryClass;

# struct Mailer;
# enum MailError { Connection, Refused(u16) }
# impl Mailer { async fn send(&self, _: &str) -> Result<(), MailError> { Ok(()) } }
struct SmtpMail {
    mailer: Mailer,
    calls: UnguardedCalls,
}

impl SmtpMail {
    fn new(mailer: Mailer, configured_host: &str) -> Self {
        let calls = UnguardedCalls::new("mail", Some(configured_host));
        Self { mailer, calls }
    }

    async fn send(&self, message: &str) -> Result<(), MailError> {
        self.calls
            .count(self.mailer.send(message), |error| match error {
                MailError::Connection | MailError::Refused(400..=499) => RetryClass::Unavailable,
                MailError::Refused(535) => RetryClass::Revoked,
                MailError::Refused(_) => RetryClass::Permanent,
            })
            .await
    }
}
```

The name belongs in `[egress.<name>]` of `data-inventory.toml`, like every destination. The
type checks no address and sets no timeout. Pass `None` as the host when a user chose it.

## Hosts in telemetry

The `egress.request` span and `egress_destination_info` name a host only when the
client's options do:

| Client options | `server.address` in the span | `server_address` in the gauge |
|---|---|---|
| `OnlyEndpoint` with `AllowedEndpoint::new` or `from_url` | the host | the host |
| `with_host_allowlist`, exact entry | the host | the entry |
| `with_host_allowlist`, wildcard entry | the wildcard, such as `*.provider.example` | the wildcard |
| `with_named_host` | the host | the host |
| `UnguardedCalls::new` with a host | no span | the host |
| `OnlyEndpoint` with `AllowedEndpoint::tenant` or `tenant_from_url` | `user-chosen` | `user-chosen` |
| Anything else, `BAUKIT_EGRESS_ALLOWED_HOSTS` included | `user-chosen` | `user-chosen` |

So a client that says nothing about its hosts leaves none in a trace. A subdomain under
a wildcard often names a customer, which is why the wildcard stands for it.
`BAUKIT_EGRESS_ALLOWED_HOSTS` says what the whole deployment permits, not who chose the
host of a request, so it names nothing. `server.port` is in the span only next to a named host.

Name the fixed hosts of a provider client in code. The list also refuses every other host:

```rust,no_run
use baukit_egress::{EgressOptions, GuardedClient, HostAllowlist};

# fn client() -> Result<GuardedClient, Box<dyn std::error::Error>> {
let hosts = HostAllowlist::parse("api.provider.example, *.files.provider.example")?;
let options = EgressOptions::default().with_host_allowlist(hosts);
let client = GuardedClient::new("provider", options)?;
# Ok(client)
# }
```

`with_named_host(&url)` names the host of a URL from operator config and changes nothing about
what the client may reach. Use it when the configured URL can be an IP address, which a list
refuses, or when the client also has to reach other hosts. Those others stay `user-chosen`.

Never put a host that a user typed into `with_host_allowlist`, `with_named_host`,
`AllowedEndpoint::new` or `AllowedEndpoint::from_url`. Give user URLs a client of their own.

The HTTP and TLS libraries below the client log hosts too. `baukit-telemetry` caps them, see
[its README](../baukit-telemetry/README.md#library-log-caps).

The gauge is set when a client is built and stays until the process ends. One client adds
at most 20 hosts and then one series with `server_address="other"`. The span keeps the name
of every listed host.

## Address policy

`AddressPolicy::PublicOnly` (the default) allows only globally reachable unicast
addresses. The tables follow the IANA IPv4 and IPv6 Special-Purpose Address
registries and the IPv6 Global Unicast assignments:

- IPv4 blocks `0/8`, `10/8`, `100.64/10`, `127/8`, `169.254/16`, `172.16/12`,
  `192.0.0/24`, `192.0.2/24`, `192.88.99/24`, `192.168/16`, `198.18/15`,
  `198.51.100/24`, `203.0.113/24`, multicast `224/4`, and `240/4`.
- IPv6 allows only `2000::/3`, minus `2001::/23`, `2001:db8::/32`,
  `2002::/16`, and the documentation block `3fff::/20`.
- IPv4-mapped addresses (`::ffff:a.b.c.d`) and the NAT64 well-known prefix
  `64:ff9b::/96` are judged by the IPv4 address they carry, so an IPv6-only
  cluster behind DNS64 still reaches public hosts.

A network-specific NAT64 prefix is not recognized. Its addresses fall outside
`2000::/3` or look like ordinary global addresses, so run the client with a
resolver that returns IPv4 answers on such networks.

`AddressPolicy::AllowLoopback` adds loopback, and plain HTTP to loopback, for
local development and tests. An `http` URL whose literal or resolved answers
include anything but loopback fails with
`EgressError::Destination(DestinationRejection::Scheme)` before a connection,
so a public host is still reached over `https` only.
`AddressPolicy::permits_plain_http` answers the same question for one address.
Never enable the policy in a deployed environment.

`fixtures/egress/address-policy-v1.json` pins every decision with address,
URL, network-construction, and multi-lookup cases, including a DNS answer that
changes between two lookups. Other runtimes that filter addresses should run
the same file.

## In-cluster services

Use `AddressPolicy::AllowPrivate` for services such as Prometheus or OpenCost
on explicitly listed cluster networks:

```rust,no_run
use baukit_egress::{AddressPolicy, EgressOptions, EgressRequest, GuardedClient, PrivateNetworks};
use url::Url;

# async fn collect() -> Result<(), Box<dyn std::error::Error>> {
let networks = PrivateNetworks::new(["10.43.0.0/16".parse()?])?;
let options = EgressOptions::default().with_policy(AddressPolicy::AllowPrivate(networks));
let client = GuardedClient::new("provider", options)?;
let url = Url::parse("http://prometheus.monitoring.svc:9090/api/v1/query?query=up")?;
let response = client.execute(EgressRequest::get(url)).await?;
# let _ = response;
# Ok(())
# }
```

`PrivateNetwork::new(address, prefix)` and CIDR parsing reject host bits,
invalid prefixes, IPv4-mapped network definitions, and networks outside
`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `100.64.0.0/10`, or
`fc00::/7`. `PrivateNetworks::new` rejects an empty list and `as_slice()`
returns its networks. Use the smallest network that covers the service.

HTTPS reaches public and listed addresses. Plain HTTP reaches listed
addresses only, so every answer for an HTTP host name must be listed.
`StaticResolver` answers pass the same checks. IPv4-mapped answers match
listed IPv4 networks and connect as IPv4. NAT64 answers carrying private IPv4
addresses stay blocked. Loopback, link-local, and other special ranges stay
blocked. Metadata addresses `169.254.169.254`, `100.100.100.200`,
`fd00:ec2::254` and `fd20:ce::254` stay blocked, along with their IPv4-mapped
forms where applicable, even when the containing private or shared range is
listed. DNS pinning, timeouts, response caps, redirect refusal, and proxy
settings stay the same.

## One configured endpoint

Use `AddressPolicy::OnlyEndpoint(AllowedEndpoint::new(host, port, allow_http)?)`
for one configured service. The allowance matches the scheme, normalized host
and effective port exactly. It accepts public, private, shared and loopback DNS
answers, but every answer must pass. Metadata, link-local, multicast,
unspecified and reserved addresses stay blocked. IPv4-mapped forms follow the
same rules. NAT64 addresses carrying non-public IPv4 addresses stay blocked.

`AllowedEndpoint::new("service.internal", 8080, true)` allows only plain HTTP to
that host and port. Set the last argument to `false` for HTTPS only. IPv6
literals need brackets. Paths are unrestricted; credentials and fragments remain
forbidden. `host()`, `port()` and `matches(&url)` expose the validated allowance.
DNS pinning, disabled proxies and unfollowed redirects still apply.

`AllowedEndpoint::new` and `AllowedEndpoint::from_url(&url)` are for hosts the
operator configures. Never pass a tenant-supplied host to them. For a host or
URL a tenant or end user supplies, use `AllowedEndpoint::tenant(host, port,
allow_http)` or `AllowedEndpoint::tenant_from_url(&url)`. Those pass only
public DNS answers and reject an IP literal that is not public, so a
tenant-controlled DNS name cannot point inward. `origin()` returns which kind
an endpoint is, `EndpointOrigin::OperatorInternal` or `EndpointOrigin::Tenant`.

`AddressPolicy::PublicHttp` accepts HTTP and HTTPS to the same public addresses
as `PublicOnly`. It checks literal addresses and every DNS answer before
connecting. Private addresses and metadata remain blocked.

## Streaming responses

`execute_stream` returns headers before reading the body. Its
`EgressStreamResponse` has `status()`, `headers()` and
`chunk().await -> Result<Option<Vec<u8>>, EgressError>`:

```rust,no_run
use baukit_egress::{EgressOptions, EgressRequest, GuardedClient};
use url::Url;

# async fn read_events() -> Result<(), Box<dyn std::error::Error>> {
let client = GuardedClient::new("provider", EgressOptions::default())?;
let url = Url::parse("https://events.example.com/stream")?;
let mut response = client.execute_stream(EgressRequest::get(url)).await?;
while let Some(chunk) = response.chunk().await? {
    // Pass these bytes to the consumer's incremental parser.
    # let _ = chunk;
}
# Ok(())
# }
```

Chunk boundaries depend on the transport and may split UTF-8 or application
messages. The whole-request timeout keeps running between reads. The total
byte limit applies across all chunks. A timeout, transport failure or size
error closes the body; later reads return `None`. Dropping the response also
cancels the body. `ResponseBody::Discard` returns no chunks.

Both response modes share destination checks, DNS pinning, status
classification and request tracing. With `with_redirect_responses()`, both
return redirect status and headers without reading the body or following the
redirect. Send each next URL through the guard again.

## Raw tunnels

`GuardedConnector::connect_tunnel` is for the proxy side of an HTTP `CONNECT`: it
resolves, checks and dials the destination and returns the TCP stream. It sends
nothing on the stream and uses no upstream proxy.

```rust,no_run
use baukit_egress::{EgressOptions, GuardedConnector};
use url::Url;

# async fn forward(mut downstream: tokio::net::TcpStream) -> Result<(), Box<dyn std::error::Error>> {
let connector = GuardedConnector::new("registry", EgressOptions::default())?;
let destination = Url::parse("https://registry.example.com:443")?;
let mut upstream = connector.connect_tunnel(&destination).await?;
tokio::io::copy_bidirectional(&mut downstream, &mut upstream).await?;
# Ok(())
# }
```

Only the scheme, host and port of the URL count. The allowlists, address policy,
DNS pinning, breaker and in-flight cap work as for `GuardedClient`, with their own
state. All resolved addresses share the connect timeout, and each gets an equal
part of it. The slot is released when the stream is returned, so the caller
limits open tunnels, their duration and the ports a client may ask for. A tunnel
counts in `egress_requests_total` with status `none` and has no duration sample.
Under a cassette transport, every tunnel fails with `EgressError::Unrecorded`.

## gRPC

With the `grpc` feature, `GuardedGrpcChannel` is the channel a generated `tonic` client
takes. Every new connection goes through the checks of `GuardedClient`: allowlists,
address policy, DNS pinning, connect timeout, TLS roots and no proxy.

```rust,ignore
use baukit_egress::{AddressPolicy, AllowedEndpoint, EgressOptions, GuardedGrpcChannel};

let endpoint = AllowedEndpoint::from_url(&url)?;
let options = EgressOptions::default()
    .with_policy(AddressPolicy::OnlyEndpoint(endpoint))
    .with_extra_root_certificates_pem(&ca_pem)?;
let channel = GuardedGrpcChannel::new("ingest", url, options)?
    .with_client_identity_pem(&certificate_pem, &key_pem)?;

let mut calls = IngestServiceClient::new(channel.clone());
let mut streams = IngestServiceClient::new(channel.streaming());
```

The channel connects on the first call, so a process starts while the server is down. A
URL the policy refuses fails each call with `FAILED_PRECONDITION`. The `EgressError`
behind a status is its `source()`.

Use `streaming()` for calls that stay open. The channel cannot tell them from unary
calls, because both look the same on the wire.

| | `channel` | `channel.streaming()` |
|---|---|---|
| Request timeout and request deadline | cover the whole call | cover the wait for the response headers |
| `grpc-timeout` set with `Request::set_timeout` | shortens the call | limits the whole stream |
| Response size | `max_response_bytes` for all messages of a call together | `tonic`'s `max_decoding_message_size` for each message |
| `max_in_flight` | one cap for these calls | a second cap of the same size for open streams |

A stream holds its slot until it ends, fails or is dropped. Some servers send the
response headers only with their first message, so such a server must answer within the
request timeout. Nothing else limits the life of a stream. The channel sends an HTTP/2
ping every five minutes while a call is open, and ends all calls of a connection that
does not answer within 20 seconds.

The breaker judges a call by its gRPC status, in the headers or in the trailers:

| Result | Breaker |
|---|---|
| `OK`, or a first response message | success |
| `UNAVAILABLE`, `INTERNAL`, `UNKNOWN`, `DATA_LOSS`, no gRPC status, a transport error | failure |
| `DEADLINE_EXCEEDED` or the request timeout | timeout |
| every other status, and a call the caller drops | ignored |

A failure after the first message does not count for the breaker. The `outcome` label of
`egress_requests_total` still shows it, because the sample is recorded when the call ends.

The options about redirects and error bodies have no effect on gRPC. The `grpc` feature
turns on HTTP/2 in `reqwest`, so a `GuardedClient` in the same build uses HTTP/2 with
servers that offer it.

## Local sockets

With the `unix-socket` feature, `UnixSocketChannel::connect("/run/daemon/daemon.sock")`
returns a gRPC channel to a daemon on the same host. It implements the `tower` service
that `tonic` clients take, and it can only dial that path. No address policy or
`egress.request` span applies, because nothing leaves the host.

## Response bodies

By default `execute` reads a `2xx` body up to `EgressOptions::max_response_bytes`
and fails with `ResponseTooLarge` above it. A webhook sender does not need the
receiver's answer, so it drops the body unread:

```rust,no_run
use baukit_egress::{EgressRequest, ResponseBody};
# use baukit_egress::GuardedClient;
# use axum::http::HeaderMap;
# use url::Url;
# async fn example(
#     client: &GuardedClient,
#     url: Url,
#     headers: HeaderMap,
#     body: Vec<u8>,
# ) -> Result<(), Box<dyn std::error::Error>> {

let request = EgressRequest::post(url)
    .with_headers(headers)
    .with_body(body)
    .with_response_body(ResponseBody::Discard);
let delivered = client.execute(request).await?;
assert!(delivered.body().is_empty());
# Ok(())
# }
```

Any `2xx` then counts as delivered, whatever its size. The connection closes
instead of returning to the pool. Non-`2xx` statuses are classified the same
way in both modes. Their bodies are read only when `with_error_body_limit` is enabled.

To read a product error code, opt in to bounded error bodies:

```rust,no_run
use baukit_egress::{EgressError, EgressOptions, EgressRequest, GuardedClient};
use axum::http::StatusCode;
# use url::Url;
# async fn example(url: Url, body: Vec<u8>) -> Result<(), Box<dyn std::error::Error>> {

let options = EgressOptions::default().with_error_body_limit(4096)?;
let client = GuardedClient::new("provider", options)?;
match client.execute(EgressRequest::post(url).with_body(body)).await {
    Ok(response) => tracing::debug!(status = %response.status(), "request succeeded"),
    Err(EgressError::Status { status: StatusCode::SERVICE_UNAVAILABLE, class, .. }) => {
        tracing::warn!(retry_after = ?class.retry_after(), "service unavailable");
    }
    Err(EgressError::Status { status: StatusCode::CONFLICT, body, .. }) => {
        let problem_code = body.as_ref().and_then(|body| body.problem_code());
        tracing::warn!(problem_code, "upstream conflict");
    }
    Err(error) => return Err(error.into()),
}
# Ok(())
# }
```

The limit must be nonzero and at most `max_response_bytes`. Both builders check that
constraint, including when lowering `max_response_bytes` after enabling capture.
`ErrorBody::bytes()` returns the captured bytes; `content_type()` returns the response's
content type. `problem_code()` returns the code from Baukit's shared JSON error envelope,
or `None` for other bodies or incomplete JSON.

Reading stops when the limit is filled and sets `truncated()`, without returning
`ResponseTooLarge`. A known-length body that fits exactly is complete. An unknown-length
body that ends exactly at the limit is marked truncated because the client stops without
waiting for more bytes. Reads share the whole request timeout. If reading fails or times
out, the status and retry class are preserved and the captured body is `None`.

## Resolver port

```rust
# use std::{future::Future, net::IpAddr};
# use baukit_egress::ResolveError;
pub trait Resolver: Send + Sync + 'static {
    fn resolve(
        &self,
        host: &str,
    ) -> impl Future<Output = Result<Vec<IpAddr>, ResolveError>> + Send;
}
```

`SystemResolver` calls the operating system through Tokio. `StaticResolver`
maps fixed names to fixed answers for tests and for pinned internal
destinations. `GuardedClient::with_resolver` takes any implementation by value, for
example one backed by a DNS library with its own cache. An `Arc<R>` is a
`Resolver` too, so a test can keep a handle to the resolver it passes in.

## Errors

`EgressError` names what failed and how to react. No variant carries the URL.

| Variant | `code()` | `retry_class()` |
|---|---|---|
| `Destination(DestinationRejection)` | `destination_not_allowed` | `Permanent` |
| `BlockedAddress` | `blocked_address` | `Permanent` |
| `Resolve` | `resolve_failed` | `Unavailable` |
| `Timeout` | `timeout` | `Timeout` |
| `Transport` | `transport_failed` | `Unavailable` |
| `Status { status, class, body }` | `upstream_status` | `classify_http_status_with_options(status, headers, options)` |
| `ResponseTooLarge { limit }` | `response_too_large` | `Permanent` |
| `CircuitOpen { retry_after }` | `circuit_open` | `RetryAfter(retry_after)` |
| `Saturated` | `saturated` | `RetryAfter(1 s)` |
| `Unrecorded { method, reason }` | `unrecorded` | `Permanent` |

`Status` uses `baukit_http::classify_http_status_with_options`. A `429` with `Retry-After`
comes back as `RetryClass::RetryAfter` and without it as `RateLimited`. Every `5xx`,
including `504`, with a valid `Retry-After` also becomes `RetryAfter`. Without a usable
header, `504` is `Timeout` and other `5xx` are `Unavailable`. `408` is `Timeout`,
`425` is `Unavailable`, `401` and
`403` are `Revoked` by default, and every other status, `3xx` included, is `Permanent`.
The body of a non-`2xx` response is not read by default. `error_body()` returns it
when capture is enabled.

Enable `EgressOptions::with_forbidden_rate_limit()` for APIs such as GitHub that report
rate limits with `403`. A usable `Retry-After` gives `RetryAfter`. Otherwise,
`x-ratelimit-remaining: 0` uses `x-ratelimit-reset` as a Unix epoch in seconds,
or gives `RateLimited` without a usable reset. Past resets give a zero delay.
Other `403` responses and all `401` responses stay `Revoked`.
`EgressOptions::forbidden_rate_limit()` reports whether the option is enabled.

The delay in `RetryAfter` is the receiver's value, clamped to
`EgressOptions::max_retry_after` (300 s by default). A receiver that sends
`Retry-After: 86400` gets its next attempt after five minutes, not a day. Set
`with_max_retry_after` to change the cap.

## Privacy

Every request runs inside an `egress.request` span with the method, the response
status, `error.type`, and the host and port when the client's options
[name the host](#hosts-in-telemetry). Failures log one debug event
with the error code and, when captured, the Baukit problem code. Neither contains raw
error bytes, the path, the query, user info, or
header values, and `EgressRequest`'s `Debug` output shows only the method, the
header names, and the body length. Transport errors drop the URL
before they are wrapped. When a cause's message contains a host the options do not
name, as a certificate for another name does, a fixed text replaces the cause, and it no
longer downcasts to `reqwest::Error`. `EgressError`'s `Debug` prints the messages of the
causes and the names of kept response headers, never the address that was dialed or a header value. Webhook URLs often embed tokens in the path or query,
so keep it that way when you add fields.

Error bodies may contain personal data. `EgressError`'s `Display` never includes the body.
`ErrorBody`'s `Debug` shows only its length, truncation flag, and problem code, and
`EgressError`'s `Debug` uses that representation. Log the problem code instead of the bytes.

## Trace propagation

`GuardedClient` sets `traceparent` and `tracestate` on every request from its
`egress.request` span through the global propagator, so the provider sees the
caller's trace. Any value the caller put in the request headers is replaced.
