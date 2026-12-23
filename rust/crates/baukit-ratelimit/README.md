# baukit-ratelimit

`baukit-ratelimit` provides identity-first and client-IP token-bucket limiting
for Axum services. The Redis adapter makes each decision in one atomic Lua
script, so multiple application instances share a consistent bucket. A bounded
in-memory adapter supports tests and Redis-less local development.

Configuration is part of `baukit_config::BaukitConfig` under `rate_limit`.
Environment values therefore follow the normal application-prefixed form, such
as `ORDERS__RATE_LIMIT__REDIS_URL` and
`ORDERS__RATE_LIMIT__IDENTITY__REQUESTS_PER_PERIOD`.

The middleware reads an already verified `baukit_auth::Principal` from request
extensions. Use `baukit_auth::establish_principal` as the outer layer when
identity limiting is enabled:

```rust
use axum::{Router, middleware, routing::get};
use baukit_auth::{AuthState, IdentityVerifier, establish_principal};
use baukit_ratelimit::{InMemoryRateLimitStore, RateLimitOptions, layers};

# fn example(verifier: impl IdentityVerifier + 'static) -> Router {
let auth = AuthState::new(verifier);
let app = layers(
    Router::new().route("/", get(|| async { "ok" })),
    InMemoryRateLimitStore::default(),
    RateLimitOptions::default(),
)
.layer(middleware::from_fn_with_state(auth, establish_principal));
# app
# }
```

Axum runs the last added layer first. A valid credential therefore selects the
identity bucket. A missing credential uses only the IP bucket. A presented bad
credential returns an authentication response before either bucket is consumed.
Client IP resolution reads Axum `ConnectInfo<SocketAddr>`, so serve the router
with `into_make_service_with_connect_info::<SocketAddr>()` (`baukit-runtime`
listeners do). With the IP scope enabled, a request without a peer address gets
a 500 and an error log instead of a shared bucket. `trusted_proxy_hops`
defaults to 0, which ignores `X-Forwarded-For`. With `n` hops only the entry at
`len - n` is parsed; client-written entries to its left are never read. IPv6
clients share a bucket per `ipv6_prefix_len` network (default /64), and
IPv4-mapped IPv6 addresses bucket as IPv4.

`RedisRateLimitStore::connect_if_enabled` returns `None` without parsing the URL
or opening a connection when both scopes are disabled. This lets deployments
turn request limiting off without setting a placeholder Redis URL. An enabled
scope still requires a valid Redis URL.

`connect_if_enabled(&options, config.startup.budget)` waits for Redis with backoff, like
`connect_with_backoff`. Connection refused, DNS, timeouts, `LOADING`, `MASTERDOWN` and Sentinel
answers without a master are retried; authentication errors, URL errors and a refused server
certificate fail at once. When Redis is
still down after the budget, the API starts anyway with a degraded store (`connect_or_degraded`).
Every decision then fails with `RateLimitStoreError`, so the layer applies `rate_limit.fail_mode`
(open by default, closed returns `503`), and a background task keeps reconnecting until Redis
answers. Each attempt uses the current credentials and CA file. `is_connected` reports whether the
store has connected.

## Redis connection modes

Use a direct URL when the deployment has one Redis replica:

```text
redis://redis.example:6379/
```

Use a Sentinel URL when the deployment has more than one Redis replica. The
comma-separated authorities are Sentinel endpoints and the sole path segment is
the Sentinel master name:

```text
redis+sentinel://sentinel-1:26379,sentinel-2:26379,sentinel-3:26379/mymaster
```

`RedisRateLimitStore::connect` selects the mode from the URL alone. Callers that
already hold the endpoints separately can use
`RedisRateLimitStore::connect_sentinel(["sentinel-1:26379"], "mymaster")`.
Sentinel URLs accept credentials for the data nodes:
`redis+sentinel://user:password@sentinel-1:26379,sentinel-2:26379/mymaster`
authenticates to the discovered master as ACL user `user`, and `:password@`
uses the `default` user. The Sentinel nodes themselves are contacted without
credentials. Credentials are read verbatim, without percent-decoding, and must
not contain `@ / , % ? #` or whitespace. Sentinel URLs do not accept database
paths, query strings, or fragments; unsupported forms fail during connection
setup instead of being partially applied.

The store speaks RESP3 and needs Redis 6 or later. It ignores a `protocol` parameter in the URL.

### Login

The URL can carry the login, as above. To keep it apart from the URL, set
`rate_limit.redis_credentials.method` and leave the user and password out of the
URL. Startup fails when the URL has them too.

| `redis_credentials.method` | Further keys |
| --- | --- |
| `url`, the default | none |
| `password` | `username`, `password` |
| `client_certificate` | `username`, `cert`, `key`, both PEM text |

Each key can be a file in the secrets directory, for example
`<PREFIX>__RATE_LIMIT__REDIS_CREDENTIALS__PASSWORD`. The store sends a password
as it is written, so it needs no URL escaping and may contain any character.

`client_certificate` needs a TLS URL and a Redis server that maps the common name
of the certificate to the ACL user (`tls-auth-clients-user CN`). The store
sends no password then. It refuses a certificate whose common name is not `username`.

Callers that build the store themselves pass
`RedisConnectionSettings::from(url).with_credentials(credentials)`.

### Changed credentials

A running process follows changed files when `baukit_runtime::reload_secrets`
runs and the configuration comes from `ConfigLoader::load_reloadable`. The store
looks for a changed URL, login or CA file every 5 seconds. It opens a new
connection, swaps it in, and closes the old one after its last command. Commands
use the old connection until the swap. If the new connection fails, the store logs
a warning, keeps the old one and tries again after 5 seconds.

Redis accepts several passwords for one ACL user. Rotate without a failed decision
in this order:

1. Add the new password to the user.
2. Change the file.
3. Wait until every process has logged `rate-limit store uses the new credentials`.
4. Remove the old password.

When the server closes the connection, for example because the login expired, the
next command opens a new one with the current credentials. Commands that were
running when it closed fail, because they may have run.

`RedisRateLimitStore::from_connection_manager` follows no changes. The connection
manager keeps the credentials it was built with.

### TLS

`rediss://` and `rediss+sentinel://` take the same URL parts and encrypt the
connection:

```text
rediss://user:password@redis.example:6379/
rediss+sentinel://user:password@sentinel-1:26379,sentinel-2:26379/mymaster
```

In Sentinel mode TLS covers the Sentinel nodes and the master they name, also
after a failover. There is no mixed mode with TLS on only one of the two.

Set `rate_limit.redis_ca_file` (`<PREFIX>__RATE_LIMIT__REDIS_CA_FILE`) to a PEM
file when a private CA signed the server certificates. The client then trusts
only the certificates in that file. Callers that build the store themselves pass
`RedisConnectionSettings::new(url).with_ca_file(path)` to the connect functions.
A CA file together with a `redis://` or `redis+sentinel://` URL is a
configuration error. A changed file takes effect without a restart, see
[changed credentials](#changed-credentials).

Without a CA file the client trusts the Mozilla roots that `webpki-roots`
compiles into the binary. It ignores the operating system's trust store and
`SSL_CERT_FILE`, so a CA that only the host trusts needs the CA file setting.

The client always verifies the certificate chain and the name, and no setting or
URL fragment turns that off. The server certificate needs a subject alternative
name for the address the client connects to:

- **Direct.** The host in the URL.
- **Sentinel nodes.** Every host in the URL.
- **Data nodes.** The address Sentinel answers with. By default that is an IP
  address, so each data node needs its own IP address as an `IP` entry. DNS
  entries do not match an IP address. Where addresses change, such as pods, set
  `sentinel resolve-hostnames yes`, `sentinel announce-hostnames yes` and
  `replica-announce-ip <host name>`. Sentinel then answers with host names, and
  `DNS` entries match.

The handshake uses `aws-lc-rs`. If the process has no default rustls provider
yet, the store installs `aws-lc-rs` as the default before it connects. A product
that wants another provider calls `CryptoProvider::install_default` earlier.

## Shared Redis and key namespaces

Several products can share one Redis. Set `rate_limit.redis_key_namespace`
(`<PREFIX>__RATE_LIMIT__REDIS_KEY_NAMESPACE`) to a per-product value such as
`orders:` and `RedisRateLimitStore::connect_if_enabled` prepends it to every
key of every store operation: token buckets, amount budgets, and amount
releases, whichever crate built the key (`rate_limit.key_prefix`,
`amount-budget:`, `suite:`, `mcp:`). The default is empty, which leaves existing
keys unchanged. A non-empty value must end with `:` and contain no whitespace or
`* ? [ ]`, so it can be used verbatim in a Redis ACL key pattern
`~<namespace>*`. Callers that build the store themselves use
`RedisRateLimitStore::with_key_namespace`.

A tenant ACL user needs only these commands:

```text
user <tenant> on ><password> resetkeys ~<namespace>* resetchannels -@all +eval +role +time +hmget +hset +pexpire +get +set +incrby +pexpireat
```

`EVAL` runs the three Lua scripts. Redis checks the commands a script calls
against the caller's ACL too, so the scripts need `TIME`, `HMGET`, `HSET`,
`PEXPIRE` (token bucket), `GET`, `INCRBY`, `PEXPIREAT` (amount budget), and
`SET` (amount release). `ROLE` is how the Sentinel mode verifies that the
discovered node is the master. The client's `CLIENT SETINFO` on connect may be
refused; the redis crate ignores that reply.

Sentinel mode resolves and verifies the writable master at startup. If a script
call fails, the store returns the error and asks Sentinel for the master again
before the next call. It never sends a call twice, because the scripts are not
idempotent and the first one may have run. Requests can observe a store error
until Sentinel names the new master, and the fail mode handles it. Clones share
the connection.

Store failures are fail-open by default and can be configured fail-closed. In closed mode the
middleware answers a store failure with `503 unavailable`, `Retry-After: 1` and the standard error
envelope, because the quota was never checked. The answer of `layers` also has
`x-baukit-unavailable-scope: service`, so clients hold back every route. The answer of a route group
does not, because its fail mode covers only that group. All
decisions record `http_rate_limit_decisions_total` with only `scope` and
`outcome` labels.

## Authenticated route groups

`authenticated_route_group` applies another token bucket to selected requests
inside an authenticated router. Construct `AuthenticatedRouteGroupOptions` with
a bounded group name and quota. The options reuse the global key prefix and
fail mode. The application supplies a principal key function and a request
predicate:

```rust
use std::time::Duration;

use axum::{Router, extract::Request, http::Method};
use baukit_auth::Principal;
use baukit_ratelimit::{
    AuthenticatedRouteGroupOptions, InMemoryRateLimitStore, Quota,
    RateLimitOptions, authenticated_route_group,
};

let rate_limit = RateLimitOptions::default();
let writes = AuthenticatedRouteGroupOptions::new(
    "item_writes",
    Quota::new(30, Duration::from_secs(60), 0)?,
    &rate_limit,
)?;
let app: Router = authenticated_route_group(
    Router::new(),
    InMemoryRateLimitStore::default(),
    writes,
    |principal: &Principal| principal.subject().to_owned(),
    |request: &Request| request.method() == Method::POST,
);
# Ok::<(), Box<dyn std::error::Error>>(())
```

Group keys use `group:<name>:` and cannot collide with global `id:` or `ip:`
keys. The group name is the metric `scope`; the extracted subject key is never
a label. Rejections include `Retry-After`, `RateLimit-Limit`,
`RateLimit-Remaining`, and `RateLimit-Reset`. The JSON error details contain the
same whole-second `retryAfter` value as the `Retry-After` header.

Place principal-establishing middleware outside the global layer and place the
global layer outside route groups. Axum runs the last added layer first:

```text
establish principal -> global identity/IP limit -> authenticated group -> route
```

Apply `baukit_http::finalize` after all of these layers so it runs first. Its CORS
layer then covers rate-limit rejections, and `baukit-http` exposes
`Retry-After`, `RateLimit-Limit`, `RateLimit-Remaining`, and `RateLimit-Reset`
to browsers by default. A limiter added outside `finalize` returns a 429 without
CORS headers, which a browser reports as a network error:

```rust
use axum::{Router, middleware, routing::get};
use baukit_auth::{AuthState, IdentityVerifier, establish_principal};
use baukit_http::{HttpOptions, finalize};
use baukit_ratelimit::{InMemoryRateLimitStore, RateLimitOptions, layers};

# fn example(verifier: impl IdentityVerifier + 'static) -> Result<(), baukit_http::HttpOptionsError> {
let auth = AuthState::new(verifier);
let limited = layers(
    Router::new().route("/", get(|| async { "ok" })),
    InMemoryRateLimitStore::default(),
    RateLimitOptions::default(),
)
.layer(middleware::from_fn_with_state(auth, establish_principal));
let app = finalize(
    limited,
    HttpOptions::default().with_allowed_origins(["https://app.example.com"])?,
);
# let _: Router = app;
# Ok(())
# }
```

`SharedRateLimitStore` wraps any adapter that implements `RateLimitStore` and
`AmountBudgetStore`. Use it when startup selects between the Redis and in-memory
adapters and both request limits and fixed-window amount budgets need the same
selection.

## Migration

Existing `layers` calls keep their behavior. Replace product-owned bearer
middleware with `baukit_auth::establish_principal` and place it outside
`baukit_ratelimit::layers`. Startup code that conditionally connects Redis can
replace its scope checks with `RedisRateLimitStore::connect_if_enabled`. Rate
limit rejections now add numeric `details.retryAfter`; their status, code,
message, and headers remain unchanged. Applications can delete response
normalizers that only copied the retry delay into the standard error body.

## Fixed-window amount budgets

`FixedWindowAmountBudget` limits units rather than requests. A caller supplies
an opaque subject and the number of units to consume. The budget admits the
whole amount or leaves the counter unchanged. Call `release` with the
decision's `window` to return units that the product did not accept after
reserving a larger amount. Units go back to the window they came from, and a
release after that window ended changes nothing. Neither does a release with the
window of a denied consume, or of one the store did not confirm: in fail-open mode
the budget allows it without knowing whether the units were taken, so units taken
just before a lost reply stay used until the window ends. Decisions
include the units left and the UTC reset instant, which callers can convert to
`Retry-After`.

Create `FixedWindowBudgetOptions` with a stable namespace, a limit, a fail
mode, and either `FixedWindow::utc_day()` or an epoch-aligned duration window.
The namespace separates Redis keys and is the only caller-defined metric label.
Do not put subject IDs in it.

`RedisRateLimitStore` checks the limit, increments the counter, and sets its
absolute expiry in one Lua script. `InMemoryRateLimitStore` implements the same
port and accepts the coordinator's clock, which makes boundary tests
deterministic. Store errors return an allowed decision with the full configured
limit in fail-open mode. Fail-closed mode returns a denied decision with zero
remaining units.

Amount-budget decisions record
`fixed_window_amount_budget_decisions_total`. Its labels are `namespace` and
`outcome`. Outcome is one of `allowed`, `denied`, `released`, or `error`;
subject values are never metric labels. Prometheus keeps the Kubernetes
namespace in `namespace`, so the platform stores the budget namespace as
`exported_namespace`.
