# baukit-test

`baukit-test` is the integration-test toolbox shared by Baukit services: Docker-backed PostgreSQL,
Redis, and Redis Sentinel fixtures, a mock OIDC issuer with JWT fixtures, and conformance assertions
that check a service actually follows the platform's contracts.

Add it under `[dev-dependencies]`. Nothing here belongs in a shipped binary.

## Testcontainers compatibility

Baukit uses testcontainers 0.28. testcontainers-modules 0.15 requires 0.27,
and the two versions require different exact bollard-stubs 1.x versions.
Products must replace testcontainers-modules with `GenericImage` to use this
version of baukit-test. The advanced fixture guards also use `GenericImage`.

```rust,no_run
use baukit_test::{InspectContainer as _, StartContainer as _};
use testcontainers::{GenericImage, ImageExt, core::{IntoContainerPort, WaitFor}};

# async fn example() -> Result<(), Box<dyn std::error::Error>> {
let container = GenericImage::new("redis", "8.12.2-alpine@sha256:7c001f908c1ff6b7cb87fabf75dce17abea4de0f4a4a1e26d94a43a7c2a4ddb2")
    .with_exposed_port(6379_u16.tcp())
    .with_wait_for(WaitFor::message_on_stdout("Ready to accept connections"))
    .with_labels(baukit_test::container_labels())
    .start_container()
    .await?;
let port = container.inspect_host_port_ipv4(6379).await?;
let url = format!("redis://{}:{port}/", container.inspect_host().await?);
# drop((url, container));
# Ok(())
# }
```

## Conformance assertions

The most useful thing in the crate is the set of checks that a service still honors a contract it
opted into:

- `assert_ops_router_conformance`: the ops router serves the endpoints in the shape `baukit-ops`
  promises.
- `assert_metrics_conformance`: required metrics exist with the right names, types, and buckets.
- `assert_auth_router_conformance`: protected routes reject missing, malformed, and expired tokens.
- `assert_openapi_no_drift`: the committed schema matches the code.
- `assert_openapi_camel_case`: every property and path or query parameter name is camelCase.
- `assert_response_matches_openapi`: a real response has a documented status, media type, and a
  body that validates against the documented schema.
- `assert_request_matches_openapi`: a request body a test sends has a documented media type and
  validates against the operation's `requestBody` schema.
- `check_product_profile_erasure_conformance`: a user-deletion path actually removes what it claims.
- `check_subject_erased`: after an erasure, no column of any table holds the subject or the user id.
- `check_limit_boundaries`: a validator accepts `limit - 1` and `limit`, then rejects `limit + 1`.
- `check_update_at_capacity` and `check_soft_delete_capacity_reuse`: live-row caps allow updates and
  release capacity after soft deletion.
- `check_postgres_live_row_cap_conformance`: two creates race for the last slot, then the check
  verifies the live count, update behavior, soft-delete release, and stable limit code.
- `check_ingress_reason_code_parity`: every named write path returns the same stable reason code.
- `check_credential_probe_conformance`: a product provider adapter maps raw HTTP responses to the
  shared credential outcomes, preserves `Retry-After`, bounds response reads, and times out.
- `check_postgres_inbox_conformance`: a product inbox adapter preserves one domain effect and one
  outbox message across first delivery, replay, concurrent replay, and transaction failures.
- `check_purge_horizon_conformance`: a product tombstone purge keeps a per-owner horizon that never
  drops, stays within its batch limit, and rejects stale pull cursors without losing a deletion to
  a concurrent pull or to a purge between two pages of a full resync.
- `check_replay_safe_mutation_conformance`: a product's keyed mutation applies its effect once,
  replays the stored result after a lost response or a restart, rejects a reused key with other
  input, leaves nothing after a rollback, and expires, cleans up, and erases its replay records.

- `protocol::lease_conformance`: a product's own lease table gives a row to one claim at a time and refuses
  every write of a claim that lost it. [Lease tables](../../../docs/guide/lease-tables.md) has an example.
- `check_job_store_conformance` (feature `job-conformance`): a `JobStore` claims in order, honors
  idempotency keys, expires leases, retries, cancels, heartbeats and enforces per-key limits.
- `check_entitlement_cache_conformance` (feature `platform-conformance`): an `EntitlementCache` lets a
  hub answer replace the free row its pull began with at any revision, no late answer replaces a newer
  row, and a free and a paid answer that nobody can order make the next read ask the hub again.

## Fakes held equal to the adapters

`check_differential` runs one seeded command stream against two implementations of a port, step by
step, and compares what each returns. On the first disagreement it drops commands one at a time
while the streams still disagree and reports the shortest stream, each step with both results. The
`adapter_vs_fake.rs` tests of `baukit-jobs`, `baukit-sync`, `baukit-ratelimit`, `baukit-push` and
`baukit-audit` use it to hold each in-memory fake equal to its PostgreSQL or Redis adapter, so a
unit test against the fake tests what production does. A fake documents what it does not copy,
such as concurrency or clock precision, on its type, and the generator leaves that out instead of
loosening the comparison.

A contract stated only in a document decays. Someone renames a metric, someone adds a route without
auth, someone changes an error envelope, and nothing fails until an alert stops firing months later.
These turn the document into a test. Each has a non-panicking `check_*` form returning a typed error
when a product wants a different report.

`audit_user_root_foreign_keys` walks the schema for foreign keys to the user root and reports mismatched
delete actions, which catches the table someone added without `ON DELETE CASCADE` before a deletion
request silently leaves rows behind.

## Security probe suites

The auth negative and cross-tenant suites walk a product's OpenAPI document and send real
requests to every operation, so a new route is covered the day it is documented. They share these
types from `security_probe.rs`:

- `SecurityTarget::router(router)` calls the app in process through `oneshot`.
  `SecurityTarget::base_url(url)` sends real HTTP, so the same suite can probe a deployed stack.
- `OperationFixtures` holds the path values, query strings, request bodies and headers each operation needs.
  `.path_value("itemId", id)` fills every path that names `itemId`,
  `.path_value_for("/runs/{id}", "id", run_id)` sets the value for one path only,
  `.query("get", "/items", "limit=10")` sets a query string for one operation,
  `.body("put", "/items/{itemId}", json)` sets a JSON body by method and path template, and
  `.header(name, value)` goes on every request, for example an `idempotency-key`.
- `RouteExclusion` is a route left out of a probe. Every report prints its reason.

Each suite has a `check_*` form returning a report or a typed error, and an `assert_*` form that
prints the report and panics with every violation.

### Auth negative suite

`check_auth_negative_suite(document, target, fixtures, case)` sends every `InvalidCredential` to
every secured operation and expects 401. `InvalidCredential::ALL` lists the cases in the order the
suite sends them: missing, expired, other audience, unknown key, `alg: none`, wrong issuer, not
yet valid, HS256 keyed with the published JWK, random `kid`, a duplicate `Authorization` header
and a `Basic` header. A 401 for the missing token must carry `WWW-Authenticate`.

The suite also sends one valid token per operation, and a 401 to it fails, so a verifier that
rejects everything does not pass. `AuthNegativeCase::new(&issuer, audience)` mints the tokens
from a `MockOidcServer`. An operation is secured when its own `security`, or the document's
top-level one, lists a requirement and no empty one. Every other operation must be declared with
`.public(method, path, reason)`, so an accidentally public route fails. `.exclude(method, path,
reason)` skips a secured one. An exclusion or public entry that names no operation also fails.
`.sessions_only()` also sends two OAuth access tokens, one with `client_id` and `scope` and one
with the header `typ: at+jwt`. Use it when the
API takes only session tokens, as with `ClerkVerifier`, and not with OIDC or WorkOS.

Clerk and WorkOS session tokens have no `aud`. Use `AuthNegativeCase::without_audience(&issuer)` for
them and add the claim that the verifier checks:
`.claim("azp", "https://app.example").sessions_only()` for `ClerkVerifier`, or
`.claim("client_id", "client_app")` for `WorkOsVerifier`. The other-audience token still names a
foreign audience.

### Cross-tenant suite

`check_cross_tenant_denied(document, target, fixtures, case)` calls every operation as principal
B with principal A's ids from the fixtures. `CrossTenantCase::new(b_token)` sets B's token.

- An operation with a path parameter must answer one of the denied statuses, 403 or 404 unless
  `.denied_statuses(...)` replaces them.
- No response body may contain a `.leak_marker(text)`, such as A's item title. Operations without
  path parameters, such as lists, are called too and fail only on a leak.
- With `.owner(a_token)`, A must reach each parameterized `GET`, and A re-reads the resource after
  each denied mutation. A changed body fails.
- A path parameter without a fixture value fails, so a new route needs a fixture or an
  `.exclude(method, path, reason)`.

This example seeds nothing itself. It takes Alice's item id and Bob's token from the test setup.
It is `no_run` because it needs a running router and a `MockOidcServer`. The same code is the
doc example on `check_cross_tenant_denied` in `src/cross_tenant.rs`, and the generated backend's
`backend/tests/conformance.rs` runs both suites against the composed router.

```rust,no_run
# async fn product_test(
#     router: axum::Router,
#     document: serde_json::Value,
#     issuer: &baukit_test::MockOidcServer,
#     alice_item_id: &str,
#     bob_token: String,
# ) {
use baukit_test::{
    AuthNegativeCase, CrossTenantCase, OperationFixtures, SecurityTarget,
    assert_auth_negative_suite, assert_cross_tenant_denied,
};

let target = SecurityTarget::router(router);
let fixtures = OperationFixtures::new()
    .path_value("itemId", alice_item_id)
    .body("put", "/v1/items/{itemId}", serde_json::json!({"title": "bob"}))
    .header("idempotency-key", "cross-tenant-probe");
let case = CrossTenantCase::new(bob_token)
    .leak_marker("alice's private title")
    .exclude("get", "/v1/shares/{shareId}", "share links are readable by any signed-in user");
assert_cross_tenant_denied(&document, &target, &fixtures, &case).await;
assert_auth_negative_suite(&document, &target, &fixtures, &AuthNegativeCase::new(issuer, "api"))
    .await;
# }
```

### Permission table

`check_permission_table(document, target, fixtures, table)` calls every operation as every caller and
compares the outcome with the table. `PermissionTable::new([...])` takes the callers, and each
`.route(method, path, [...])` holds one `Access` per caller:

```rust,no_run
# async fn product_test(
#     router: axum::Router,
#     document: serde_json::Value,
#     item_id: &str,
#     member_token: String,
#     owner_token: String,
# ) {
use baukit_test::{
    Access::{Allowed, NotFound, Unauthenticated},
    Caller, OperationFixtures, PermissionTable, SecurityTarget, assert_permission_table,
};

let table = PermissionTable::new([
    Caller::anonymous(),
    Caller::bearer("member", member_token),
    Caller::bearer("owner", owner_token),
])
.route("get", "/items", [Unauthenticated, Allowed, Allowed])
.route("delete", "/items/{id}", [Unauthenticated, NotFound, Allowed]);
let fixtures = OperationFixtures::new().path_value("id", item_id);
assert_permission_table(&document, &SecurityTarget::router(router), &fixtures, &table).await;
# }
```

- The number of callers is part of the type. A product without personal tokens or organizations
  passes fewer callers, and a row that misses one does not compile.
- `Allowed` means a 2xx. A 400 or 415 from the body parser matches no outcome, because it does not
  show whether the route let the caller in. Give each write a body that the route accepts.
- An operation without a row fails, and so does a row for an operation that is not in the document.
  `.exclude(method, path, reason)` leaves one out.
- `Caller::header(name, value)` adds a header to one caller's requests. Use it for an
  `idempotency-key`, which two callers must not share.
- Rows run from top to bottom and callers from left to right. Put an operation that deletes a fixture
  last.

### Access table

`check_access_table(&router, &table, &document)` checks the router against the `AccessTable` of
`baukit_auth::access`. It calls every route of the table, also one that the document leaves out:

- without a credential, and expects 401 unless the route is public.
- for a route with permissions, as an API token that has all permissions of the table except one, once
  for each permission the route needs, and expects 403.
- for a route for sessions, as an API token with every permission, and expects 403.
- for a route with `Access::AsksFirst`, as an API token that has to ask, and expects 202, 404 or
  `must_ask_first`. A route that answers 400, 415, 422 or 503 failed before it asked. The report lists it in
  `unasked`, so test its question with a real request.

It does not test `Access::selects`. The layer refuses a limited credential on a route without the mark, and
only a test with two containers shows that the queries of a marked route filter.

```rust,no_run
# async fn product_test(
#     router: axum::Router,
#     table: baukit_auth::access::AccessTable,
#     document: utoipa::openapi::OpenApi,
# ) {
baukit_test::assert_access_table(&router, &table, &document).await;
# }
```

The error names each handler that sits outside the `enforce_access` layer. That handler has then run,
so use a test database. The check needs no token and no fixtures. Pass the router without its rate
limiter, because the many requests would get 429. If the router also limits the writes of each account,
call `assert_access_table_with_callers` with a function that returns a new `AccessTableCaller` for each
request:

```rust,no_run
# async fn product_test(
#     router: axum::Router,
#     table: baukit_auth::access::AccessTable,
#     document: utoipa::openapi::OpenApi,
# ) {
use baukit_test::AccessTableCaller;
use uuid::Uuid;

let next_caller = async || {
    let owner_id = Uuid::new_v4();
    AccessTableCaller { subject: format!("account-{owner_id}"), owner_id }
};
baukit_test::assert_access_table_with_callers(&router, &table, &document, next_caller).await;
# }
```

The function can create the account in the test database. A rule whose method the router lacks passes,
because the layer answers 403 there as well.

### Pull conformance

Pull SQL for sync tables is product code. `check_pull_conformance(&adapter)` drives a product
`PullConformanceAdapter` through `create_owner`, `write` and `pull`. It stamps several rows with
one revision across two tables, overwrites rows while a pull pages, pages one row per table at a
time, and fails with a `PullConformanceError` when a page is out of `(revision, id)` order, paging
never finishes, or the replica differs from the source. `assert_pull_conformance` panics instead.

A page that merges another number of tables, or an endpoint with a fixed page size, passes options.
`write` then gets the table indexes `0..tables`, and the check seeds each table with more rows than the limit:

```rust
use std::num::{NonZeroU32, NonZeroUsize};
use baukit_test::{PullConformanceAdapter, PullConformanceOptions, assert_pull_conformance_with};

async fn pull_merges_every_table<A: PullConformanceAdapter>(adapter: &A, tables: NonZeroUsize, page: NonZeroU32) {
    let options = PullConformanceOptions::default().with_tables(tables).with_limit(page);
    assert_pull_conformance_with(adapter, options).await;
}
```

## OpenAPI requests and responses

`assert_response_matches_openapi` checks one response a test received against the operation it
answers in the serialized document. Pass the documented path template, not the request URL:

```rust
use baukit_test::{ObservedResponse, assert_response_matches_openapi};
use serde_json::json;

let document = json!({
    "openapi": "3.1.0",
    "paths": {"/items/{id}": {"get": {"responses": {"200": {
        "description": "Item",
        "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Item"}}}
    }}}}},
    "components": {"schemas": {"Item": {
        "type": "object",
        "required": ["id"],
        "properties": {"id": {"type": "string", "format": "uuid"}}
    }}}
});
let body = br#"{"id":"0190a6d8-8f43-7c1e-9b35-3f9d7c1b2a10"}"#;

assert_response_matches_openapi(
    &document,
    &ObservedResponse {
        method: "GET",
        path: "/items/{id}",
        status: 200,
        content_type: Some("application/json; charset=utf-8"),
        body,
    },
);
```

The status matches an exact code, then its class such as `4XX`, then `default`. Response `$ref`s
resolve inside the document. A body must be present exactly when the response documents content,
and it needs a `Content-Type`. The media type matches exactly, then `type/*`, then `*/*`. Bodies of
`application/json` and `+json` media types validate as JSON Schema 2020-12 against the document's
`components`, with `format` checked, so a malformed UUID or date-time fails. Other media types,
such as a PDF, only have to be documented. `check_response_matches_openapi` returns an
`OpenApiContractError` instead of panicking; a schema violation lists every failing value with its
JSON pointer.

`assert_request_matches_openapi` checks the body of a request a test sends against the
operation's `requestBody`, before or after the service answers it:

```rust
use baukit_test::{ObservedRequest, assert_request_matches_openapi};
use serde_json::json;

let document = json!({
    "openapi": "3.1.0",
    "paths": {"/items": {"post": {
        "requestBody": {"required": true, "content": {"application/json": {"schema": {
            "type": "object",
            "required": ["name"],
            "properties": {"name": {"type": "string"}}
        }}}},
        "responses": {"201": {"description": "Created"}}
    }}}
});

assert_request_matches_openapi(
    &document,
    &ObservedRequest {
        method: "POST",
        path: "/items",
        content_type: Some("application/json"),
        body: br#"{"name":"Gear"}"#,
    },
);
```

A `requestBody` `$ref` resolves through `components.requestBodies`. An empty body passes unless
the request body is `required`, and an operation without a `requestBody` rejects any body. Media
types and JSON bodies follow the response rules above, and `check_request_matches_openapi` returns
the same `OpenApiContractError`. Parameters and headers are not checked.

Build the document with `serde_json::to_value(openapi_document())` or read the committed
`openapi.json`, so the test checks the same document clients see.

## Simulated time and seeded secrets

`SimClock` implements the `baukit-core` `Clock` port. Its wall time is a fixed epoch plus the time
tokio's clock has moved since the `SimClock` was made, so under `#[tokio::test(start_paused = true)]`
`tokio::time::advance` moves `now()` and `instant()` together. `SimClock::from_seed(seed)` picks an
epoch between 2020 and 2040 from the seed, and `SimClock::starting_at(timestamp)` names one.

```rust
use baukit_core::clock::Clock;
use baukit_test::SimClock;

# tokio::runtime::Builder::new_current_thread().enable_time().start_paused(true).build().unwrap().block_on(async {
let clock = SimClock::from_seed(7);
let before = clock.now();
tokio::time::advance(std::time::Duration::from_secs(90)).await;
assert_eq!(clock.now().duration_since(before).as_secs(), 90);
# });
```

### App and database clocks that differ

A repository that writes a time with SQL `now()` and compares it with the app's clock works on one host and
fails when the two clocks differ: a job requeued by the database is not due yet for a worker whose clock is
behind. `check_clock_skew` runs a test twice, with the app clock `CLOCK_SKEW` behind the database clock and
then ahead of it. Give the `SkewedClock` to everything in the test that reads the time.

```rust,no_run
# use baukit_core::clock::Clock;
# async fn example(pool: sqlx::PgPool) -> Result<(), Box<dyn std::error::Error>> {
baukit_test::check_clock_skew(async |clock| {
    let due = clock.now();
    // Build the repository with `clock`, write a row and read it back at `due`.
    # let _ = (due, &pool);
    Ok::<(), sqlx::Error>(())
})
.await?;
# Ok(())
# }
```

`SeededSecretRng` is a repeatable `SecretRng` behind the `test-support` feature. Enable that
feature only in `[dev-dependencies]`, so production code can only reach `OsSecretRng`.

## Container fixtures

```rust,no_run
# async fn example() -> Result<(), Box<dyn std::error::Error>> {
let postgres = baukit_test::start_postgres_with_migrations("migrations").await?;
let pool = sqlx::PgPool::connect(postgres.connection_url()).await?;
# let _ = pool;
# Ok(())
# }
```

`start_postgres` runs PostgreSQL 18.6 Alpine. It, `start_redis`, and `start_redis_sentinel` bind random
host ports and hand back a container that lives until the value drops, so tests run in parallel
without fighting over ports. The Sentinel fixture builds a real master/replica/sentinel topology in
one network namespace and publishes every node on the host port it listens on. Sentinel announces
`127.0.0.1` addresses, so the test host reaches each node also under rootless Docker.

### Leaked containers

Baukit enables the testcontainers watchdog to stop and remove registered containers on
SIGINT, SIGTERM, and SIGQUIT. Normal fixture drops also remove containers. SIGKILL and OOM
kills cannot be caught. The watchdog can fail if Docker is unavailable or a registered
container was removed outside testcontainers.

Every Baukit container fixture has these labels:

- `dev.baukit.test=true` marks a test container.
- `dev.baukit.test.pid` identifies the owning process.
- `dev.baukit.test.pid-ns` contains the target of `/proc/self/ns/pid`, when readable.
- `dev.baukit.test.host` contains `/proc/sys/kernel/hostname`, or `/etc/hostname` as a
  fallback, when readable.
- `dev.baukit.test.binary` contains the executable's file name, when available.
- `dev.baukit.test.manifest-dir` contains `CARGO_MANIFEST_DIR` from the test process's
  environment, when set. It identifies the crate and worktree.
- `dev.baukit.test.started-at` records Unix seconds.

For a container started directly with testcontainers, apply `baukit_test::container_labels()`
with `ImageExt::with_labels` before `.start_container()`. Use `StartContainer::start_container`
instead of `AsyncRunner::start` because concurrent first starts in one process can panic inside
conquer-once 0.4.0, which testcontainers' watchdog uses.

### Stalled Docker calls

testcontainers 0.28 bounds only container start and the readiness wait. `start_container` also
bounds the Docker calls before them: it inspects the image (`IMAGE_INSPECT_TIMEOUT`, 30 s), pulls
it only when it is not local (`IMAGE_PULL_TIMEOUT`, 600 s), and gives create
`CONTAINER_CREATE_TIMEOUT` (120 s) on top of the request's startup timeout.
`InspectContainer::inspect_host` and `inspect_host_port_ipv4` bound the host and port inspects of a
started container to `CONTAINER_INSPECT_TIMEOUT` (30 s). A call that runs out returns
`TestcontainersError::Other` holding a `ContainerStepTimeout` that names the step, the image or
container id, and the elapsed time, so a stalled daemon fails the test instead of hanging it. Each
call also logs `docker call started` and `docker call finished` at info level.

Run [`scripts/reap-test-containers.sh`](../../../scripts/reap-test-containers.sh) on the
local Linux Docker host to remove running or stopped containers whose owning process is
gone, or whose PID now belongs to a different binary. It touches only containers labelled
`dev.baukit.test=true` whose host and PID namespace labels both match the reaper's own.
It skips containers with missing or mismatched host or namespace labels, including tests
in other devcontainers or on another host sharing the daemon. It also skips cleanup and
reports why on stderr when `DOCKER_HOST` is set to anything other than a Unix socket, or
its own host name or PID namespace is unreadable. It preserves containers when the PID
is missing or invalid, or a live process's executable cannot be checked. Preview the
candidates first:

```sh
./scripts/reap-test-containers.sh --dry-run
```

For hourly cleanup, put these units in `/etc/systemd/system/`. Replace the script path
with your checkout's absolute path. The service needs Docker access and permission to
read the owning processes' `/proc/<pid>/exe` links. It must use the same host PID namespace
as the tests, have the same host name, and use a local Docker daemon.

`baukit-reap-test-containers.service`:

```ini
[Unit]
Description=Remove orphaned Baukit test containers

[Service]
Type=oneshot
ExecStart=/absolute/path/to/baukit/scripts/reap-test-containers.sh
```

`baukit-reap-test-containers.timer`:

```ini
[Unit]
Description=Check for orphaned Baukit test containers hourly

[Timer]
OnCalendar=hourly
Persistent=true

[Install]
WantedBy=timers.target
```

Enable the timer with `sudo systemctl enable --now baukit-reap-test-containers.timer`.

### PostgreSQL options

`PostgresTestOptions` builds the same container with three extra choices. `with_image` swaps the
image, for example `postgres` at `18.7-alpine3.23`. `with_app_role` creates a login role
without superuser or `BYPASSRLS` before migrations run, so row-level security policies apply to the
connection the product's code uses. `with_migrations` applies SQLx migrations as the `postgres`
superuser.

```rust,no_run
# async fn example() -> Result<(), Box<dyn std::error::Error>> {
use baukit_test::{PostgresAppRole, PostgresTestOptions};

let postgres = PostgresTestOptions::new()
    .with_image("postgres", "18.7-alpine3.23@sha256:60aac580d8dbe3093c097bb1d11f9e62999814d3a1da2c1aaf729c0b7db117f2")
    .with_app_role(PostgresAppRole::new("app_user", "app-secret")?)
    .with_migrations("migrations")
    .start()
    .await?;
let database = postgres.create_database().await?;
let admin = sqlx::PgPool::connect(database.connection_url()).await?;
let app = sqlx::PgPool::connect(database.app_connection_url().expect("app role is set")).await?;
# let _ = (admin, app);
database.drop_database().await?;
# Ok(())
# }
```

The app role gets `USAGE` on schema `public` and default `SELECT`, `INSERT`, `UPDATE`, and `DELETE`
on tables and `USAGE, SELECT` on sequences that the migrations create. A migration can still revoke
or narrow those grants. The role name must match `[a-z_][a-z0-9_]*`, and the password may use only
URL-unreserved characters because it ends up in the connection URL. When the role already exists,
Baukit leaves its password alone and fails with `PostgresTestError::InvalidAppRole` if the role is a
superuser or bypasses row-level security.

With these grants a test passes although a migration forgot one. When the runtime role of the product does not own
its tables, create it with `PostgresAppRole::new(..)?.with_migration_grants_only()`. It then has only the rights
that your migrations grant.

A build with `trace-validation` writes its trace lines to `baukit_trace_events`, which the app role may not create.
With the feature `trace-validation` of `baukit-test`, a fixture with an app role and migrations creates that table
with the login of the migrations and grants the app role `SELECT` and `INSERT` on it. Turn the feature on where the
traced build of the product is turned on:

```toml
[features]
trace-validation = ["baukit-jobs/trace-validation", "baukit-test/trace-validation"]
```

A test that applies its migrations after the start of the fixture calls
`baukit_trace::database::create_events_table` itself.

Run the product under test with that login, not only the migrations, or a missing right shows up in production
first:

```rust,no_run
# async fn example() -> Result<(), Box<dyn std::error::Error>> {
use baukit_test::{PostgresAppRole, PostgresMigrationOwner, PostgresTestOptions};

let postgres = PostgresTestOptions::new()
    .with_migrations("migrations")
    .with_migration_owner(PostgresMigrationOwner::default())
    .with_app_role(PostgresAppRole::new("shop_app", "app")?.with_migration_grants_only())
    .start()
    .await?;
let product = sqlx::PgPool::connect(postgres.app_connection_url().expect("app role is set")).await?;
# let _ = product;
# Ok(())
# }
```

Roles belong to the whole server. The fixture creates the role before the migrations run, and tests that start at the
same time on one server share it. `owner_connection_url` is for `assert_subject_erased`, which reads every table.

`create_database` gives one test its own database on a shared container, named
`baukit_test_<uuid>`, with the same grants and migrations. `drop_database` drops it with
`WITH (FORCE)` and reports errors; dropping the value without calling it runs the same statement on
a helper thread and ignores failures.

`PostgresTestDatabases` does the same against a server the test does not start, such as a
`DATABASE_URL` in CI. Pass it a URL for a role that can create databases and roles. Every database
it creates is dropped when its `PostgresTestDatabase` drops, so a shared server does not collect
test databases. Inside a Tokio runtime the guard starts the drop and the runtime waits for it at its
shutdown. Await `drop_database()` when the test itself needs the database gone.

```rust,no_run
# async fn example() -> Result<(), Box<dyn std::error::Error>> {
use baukit_test::PostgresTestDatabases;

let admin_url = std::env::var("DATABASE_URL")?;
let database = PostgresTestDatabases::new(admin_url)
    .with_migrations("migrations")
    .create()
    .await?;
let pool = sqlx::PgPool::connect(database.connection_url()).await?;
# let _ = pool;
# Ok(())
# }
```

To migrate once and copy per test, make the migrated database the template and clone it. PostgreSQL
refuses to copy a template that has open connections, so close its pools first.

```rust,no_run
# async fn example(databases: baukit_test::PostgresTestDatabases) -> Result<(), Box<dyn std::error::Error>> {
let template = databases.clone().with_migrations("migrations").create().await?;
let database = databases.create_from_template(&template.as_template()).await?;
let pool = sqlx::PgPool::connect(database.connection_url()).await?;
# let _ = pool;
# Ok(())
# }
```

`PostgresDatabaseName::new` accepts only `[a-z_][a-z0-9_]*` up to 63 bytes, so the template and the
clone are never built from free text. `drop_named` drops a database by such a name with `WITH (FORCE)`.

### Dependency faults

`PostgresTestContainer::fault` and `RedisTestContainer::fault` return a handle with `stop`, `start`,
`pause` and `resume`. `stop` kills the container at once. `start` brings it back with its data and
waits until `pg_isready` or `redis-cli ping` passes. `pause` freezes the server, so open connections
get no answer until `resume`. Docker gives a restarted container a new random port, so start the
fixture with `PostgresTestOptions::with_stable_host_port` or `start_redis_with_stable_port` when the
test restarts it. `start` fails with `FaultError::PortChanged` otherwise.
`start_with_stable_ports` does this for any container request. When the Docker daemon refuses a port
as taken, it removes that container and starts another on other ports. Stable ports come from
20000-29999, so keep the ephemeral port range of a rootless daemon's network namespace outside it.
A port stays reserved until the test process exits, also while its container is stopped.
`RedisSentinelTestContainer::master_fault` does the same for the Sentinel master.

For a dependency that is down from the start, take a `RefusingPort`. It refuses connections and keeps its
port until you drop it, and `listen` brings the dependency up on the same port. A port from a listener that
you bound and dropped can go to a server in another test, which then answers.

```rust,no_run
# async fn example() -> Result<(), Box<dyn std::error::Error>> {
let postgres = baukit_test::PostgresTestOptions::new()
    .with_stable_host_port()
    .start()
    .await?;
postgres.fault()?.stop().await?;
// assert the service under test reports the outage
postgres.fault()?.start().await?;
# Ok(())
# }
```

`start_toxiproxy` runs Toxiproxy 2.13.0 for faults on the wire. A proxy forwards a host port to an
upstream, and toxics change the traffic: `Toxic::Latency` delays it, `Toxic::ResetPeer` sends a TCP
reset, and `Toxic::Timeout` holds the data and closes the connection later. One fixture publishes 8
proxy ports.

```rust,no_run
# async fn example() -> Result<(), Box<dyn std::error::Error>> {
use std::time::Duration;
use baukit_test::{Toxic, ToxicDirection};

let redis = baukit_test::RedisTestOptions::new()
    .with_own_container("proxied through Toxiproxy")
    .start()
    .await?;
let toxiproxy = baukit_test::start_toxiproxy().await?;
let proxy = toxiproxy
    .proxy_container("redis", redis.container().ok_or("no container")?, 6379)
    .await?;
let toxic = proxy
    .add_toxic(
        Toxic::Latency { latency: Duration::from_millis(500), jitter: Duration::ZERO },
        ToxicDirection::Downstream,
    )
    .await?;
// connect the client under test to `proxy.address()`
proxy.remove_toxic(&toxic).await?;
# Ok(())
# }
```

These need a running Docker daemon. Mark tests that use them `#[ignore]` and run them explicitly:

```bash
cargo test --manifest-path rust/Cargo.toml -- --include-ignored
```

## Auth fixtures

`MockOidcServer` serves discovery and JWKS documents and signs tokens the real `OidcVerifier` accepts,
so the whole verification path runs in a test without a live identity provider. It also tests the
verifier's JWKS cache. `jwks_url` feeds `OidcVerifier::from_jwks_uri` when a test skips discovery.
`jwks_request_count` counts JWKS requests, and `set_jwks_delay` holds each response back, so a test
can prove that concurrent refreshes share one request, that a cache TTL triggers a refetch, and that
a timeout fires. `mint_with_type` sets the `typ` header. `mint_with_key_id` signs with the active key under a `kid` the JWKS does not
publish, for unknown-key refresh and negative caching:

```rust,no_run
# async fn example() -> Result<(), Box<dyn std::error::Error>> {
use std::time::Duration;

use baukit_auth::{OidcConfig, OidcVerifier};
use baukit_test::MockOidcServer;

let server = MockOidcServer::start().await?;
let verifier = OidcVerifier::from_jwks_uri(OidcConfig::new(server.issuer(), "api")?, server.jwks_url())?;
let claims = server.claims("user-123", "api", Duration::from_secs(60))?;
let unknown = server.mint_with_key_id(&claims, "unpublished-key")?;
assert!(verifier.verify(&unknown).await.is_err());
assert!(verifier.verify(&unknown).await.is_err());
assert_eq!(server.jwks_request_count(), 1);
# Ok(())
# }
```

`hs256_token`,
`rs256_token`, `rs256_token_with_key_id`, and `unsigned_token` build tokens from `JwtClaims`, including
the malformed ones you need for negative cases. `InMemoryApiTokenStore` implements `ApiTokenStore` for
tests that exercise personal access tokens. It stores grants with the token and, like the PostgreSQL
store, never moves `last_used_at` backwards. Call `fail_with` with `ApiTokenStoreError::Internal` or
`ApiTokenStoreError::PolicyRejected` to test both failure paths without a database adapter.

`InMemoryClientGrantStore` implements `ClientGrantStore` for tests with connected OAuth clients. Build
their principal with `Principal::with_client` and `Principal::with_scopes`, and call `fail_with` to test
a store outage.

`InMemoryPendingActionStore` implements `PendingActionStore` for tests of "ask me first". Its closure runs an
approved action. Call `end_credential` when a test revokes a credential, because the fake reads none.

`InMemoryCredentialUsage` counts writes and spending against daily limits like `credential_usage` and
`spend_holds` on PostgreSQL (`SpendRefusal` models a refused spend hold). It is a plain value, so a fake transaction works on a clone and keeps it only when it commits.

`InMemorySelectableObjects` implements `SelectableObjects` for tests of chosen objects.

`FakeConnector` plays back scripted outbound-integration scenarios, including signature headers, for
testing retry and failure handling without a real upstream.

`ScriptedCredentialProbeHttp` is the lower-level fake for provider credential checks. It returns
queued status, header, body, or pending responses and records only a call count. It never retains
request headers, paths, bodies, or credentials. Pass product-authored responses to
`CredentialProbeConformanceCases`, then use `check_credential_probe_conformance` with a closure that
builds the product adapter against the supplied loopback origin with the supplied request timeout. Baukit does not need a provider name
or a branch for provider-specific scope and response rules. Every case also requires an
`egress.request` span, so an adapter that calls the provider with a raw `reqwest::Client` instead of
`baukit_egress::GuardedClient` fails.

## Inbox and webhook fixtures

Implement `PostgresInboxPort` in a product integration test. The adapter maps `InboxScope` to the
product's owner, source, and event ID columns, then maps its stored result to `InboxReceipt`. Run
`check_postgres_inbox_conformance` against a fresh PostgreSQL database. The check races two exact
deliveries and verifies rollback after the inbox insert, domain write failure, and outbox write
failure. It also checks owner and source isolation and reads the outcome again after process-local
state is discarded. Inbox values that carry product identifiers, payloads, or outcomes do not
implement `Debug`.

The `baukit-webhook-v1` signature lives in `baukit_core::webhook_signature` (feature
`webhook-signature`), so senders and receivers use it at runtime and tests check against the same
code. `ScriptedWebhookReceiver` records bounded requests without a
`Debug` implementation and returns queued statuses in order. Use it to test successful delivery,
`Retry-After`, permanent receiver responses, timeouts, stable request bodies, and idempotency headers.

These APIs are additive. Existing connector and credential-probe tests need no migration. Products
adopting the inbox check must use a uniqueness constraint over owner, source, and event ID. Products
adopting the signature must version their signature header and retain the previous verification
key for their documented rotation overlap.

## Erased-subject scan

`check_product_profile_erasure_conformance` counts the rows of the tables a product lists, so it
cannot see a table nobody listed. `check_subject_erased` reads the tables from the database. Seed an
account, then hand over the pool, the path of `data-inventory.toml`, the subject with every user or
owner id, and a closure that runs the product's erasure:

```rust,no_run
use baukit_test::{SeededSubject, assert_subject_erased};

# async fn erase_account(pool: &sqlx::PgPool, subject: &str) -> Result<(), sqlx::Error> { Ok(()) }
# async fn example(pool: sqlx::PgPool, user_id: String) {
let subject = "erased-subject";
let kept = assert_subject_erased(
    &pool,
    "data-inventory.toml",
    SeededSubject { subject, user_ids: &[&user_id] },
    || erase_account(&pool, subject),
)
.await;
assert!(kept.iter().all(|kept| kept.rows.table != "job_outbox"));
# }
```

The scan runs one query per table and searches every string, uuid, json and jsonb column, with their
arrays and composites. It finds an identifier inside a longer text or a JSON document and ignores
case. A hash of the identifier does not match. It does not read `bytea` columns.

- A table with `erasure = { exempt = "reason" }` in the inventory may keep the identifier. The check
  returns those rows with the reason. Any other match fails, also in a table the inventory does not
  name.
- A table with `erasure = { delete = "..." }` must hold a row before the erasure, or the check fails:
  an empty table proves nothing.
- A failure names the table, the column and the number of rows, never the value.
- Connect as the owner of the tables. When row security would hide rows from the role, the check
  fails with a database error.

## Purge-horizon fixtures

Implement `PurgeHorizonAdapter` in a product integration test against a fresh PostgreSQL database,
then run `check_purge_horizon_conformance`. The adapter creates owners, writes live rows and
tombstones with a given `deleted_at`, runs one purge batch, pulls from a cursor, reads the horizon,
and erases an owner. Its `purge_batch` returns the number of rows it removed, and `pull` returns
`PurgeHorizonPull::ResyncRequired` for the product's 409 response.

The check drains everything already expired before each case, so one database can serve every
case. It covers horizon monotonicity, cursor zero and cursors at, above, and below the horizon,
batch limits, owner isolation, and erasure. For the race, `pull` must call `PullPause::reached`
after its cursor check and before it reads rows, inside the same transaction. The check purges the
owner while the pull is paused. A pull that passed its cursor check must still return the purged
tombstone, or the purge must wait for the pull to finish. A product that reads the horizon in one
transaction and rows in another fails this case.

`pull_page` serves one page of a full resync with one row per table. Its `Position` is all that a
client stores after a page and sends with the next request, so for `open_pull_window` it is the
cursor and `horizonRevision`. Two cases use it, on an owner whose live rows lie below the horizon.
A pass must finish with every live row. A pass must get `resync_required` when a purge raises the
horizon between two pages, because an earlier page may have returned the row whose tombstone is now
gone.

`push_deletion` deletes a row through the product's push, with the time the client claims. The check
pushes one deletion 90 days behind the server's clock and one 90 days ahead. Both must stay pullable
until the retention has passed since the server got them, and both must be purged after it.

## Replay-safe mutation fixtures

Implement `ReplaySafeMutationAdapter` in a product integration test against a fresh PostgreSQL
database, with the product's real roles and row-level security, then run
`check_replay_safe_mutation_conformance` with four JSON bodies in `ReplayConformanceInputs`. The
protocol it checks is [replay-safe mutations](../../../docs/platform/replay-safe-mutations.md).

`execute` runs one keyed request through the product's replay path and returns
`ReplayOutcome::Applied`, `Replayed`, `Conflict`, or `InProgress`, each with the stored
`ReplaySnapshot` where there is one. Inside the transaction, after the effect and the replay record
are written and before `COMMIT`, it calls `CommitCheckpoint::reached`. When that returns
`InjectedRollback`, the adapter rolls back and returns an error. The other methods count effects
and replay records, move an owner's records past the horizon, run one cleanup batch with a limit,
erase an owner, and drop process-local caches as a restart would.

The cases are a lost response, an equivalent body with reordered members, changed input under one
key, two simultaneous requests with one key, owner and operation isolation, a rollback before
commit, a crash after commit, expiry, bounded cleanup, and erasure. For the race, the check pauses
the first request at the checkpoint and sends the second. The second must replay the first
result or report `InProgress`, and only one effect may commit. The cleanup case runs
`purge_expired` in the product's cleanup role; a job that runs under `FORCE ROW LEVEL SECURITY`
without a matching policy deletes nothing and fails. Violation messages name the case and never
contain adapter errors, keys, or bodies.

## Resource limits

Products own their limits and reason codes. `baukit-test` checks the behavior without knowing either.
Use `check_limit_boundaries` with a payload builder and the product validator:

```rust
# tokio_test_block(async {
use baukit_core::limits::trimmed_unicode_scalar_count;
use baukit_test::check_limit_boundaries;

check_limit_boundaries(
    120,
    |length| "é".repeat(length),
    |text| async move {
        if trimmed_unicode_scalar_count(&text) <= 120 {
            Ok(())
        } else {
            Err("text_too_long")
        }
    },
)
.await?;
# Ok::<(), baukit_test::LimitsConformanceError>(())
# });
# fn tokio_test_block<F: std::future::Future>(future: F) -> F::Output {
#     tokio::runtime::Builder::new_current_thread()
#         .build()
#         .expect("runtime")
#         .block_on(future)
# }
```

Import measurements and checks from `baukit_core::limits`.

Implement `LiveRowLimitAdapter` around a fresh owner or parent fixture. Run
`check_update_at_capacity` and `check_soft_delete_capacity_reuse` separately because each helper fills
the fixture to its cap. Use `NamedIngress` with `check_ingress_reason_code_parity` to invoke REST,
sync, import, and local write paths against the same invalid input. The caller-supplied extractor reads
the product's reason code from each output.

For a PostgreSQL cap, implement `PostgresLiveRowCapAdapter` around a clean scope and run
`check_postgres_live_row_cap_conformance`. The adapter uses `&self` so its two raced creates can take
separate connections from a pool. The check fills all but one slot, requires exactly one raced create
to succeed, updates at capacity, soft-deletes a row, and creates a replacement. It compares the
rejected create with the product's stable limit code without formatting the rest of the product error.
See the [PostgreSQL live-row cap recipe](../../../docs/platform/live-row-caps.md) for row-lock,
serializable, counter, and slot-constraint SQL.

The PostgreSQL API is additive. Existing `LiveRowLimitAdapter` implementations and sequential checks
remain available. Migrate a database-backed suite by adding a separate clean-scope adapter for the
race check; no existing helper call needs to change.

## Telemetry in tests

`init_test_tracing` installs a lightweight subscriber for tests that just need log output. It is not an
isolated telemetry runtime.

Real `baukit-telemetry` initialization is process-global and cannot be reset, even after shutdown. Every
assertion needing a real recorder, subscriber, or exporter has to live in one test per binary that
initializes telemetry exactly once. Split them across two tests and the second fails depending on
execution order, which is a miserable afternoon to debug from the symptom.

## Operability conformance

Five helpers check that an incident can be followed from a request id to a trace and its log lines.
Spans and log lines come from `baukit_telemetry::testing::TraceCapture`, which installs the
in-memory span exporter and the deployed JSON log format as the thread's default subscriber. Run
these tests on a current-thread Tokio runtime so every task sees that subscriber. The three helpers
that read spans need the `observability` feature.

`assert_trace_continuity` takes the exported spans, a `TraceContinuityCase` such as
`TraceContinuityCase::new("POST /items", "item.created")`, and the `traceparent` headers an outbound
receiver saw. It requires the `job {kind}` span to start a new trace with a span link into the
request's trace, the request's `request_id` on the job span, an `egress.request` span in the job's
trace, and an outbound `traceparent` that names that egress span.

`assert_route_observability` sends one request per OpenAPI operation, each with its own
`x-request-id`. On the healthy router it requires a `{METHOD} {template}` span whose `http.route` is
the template, and one `request completed` access line with the request id, the template as `route`
and the span's `trace_id`. It then sends the same request to a second router built from the same
`router` function with ports that fail on every call, and requires a 5xx and an `ERROR` line with
that request id and trace id. No test-only route goes into production code: the failure comes from
the test wiring. A route that never reaches a port is listed with
`RouteObservabilityCase::without_forced_failure` and a reason, which the report prints.

`assert_log_hygiene` checks every captured JSON line for the telemetry spec section 3 fields
(`timestamp`, `level`, `message`, `target`, and `trace_id` with `span_id`). A string anywhere in a
line that looks like an email address, a bearer credential or a JWT fails the check. The error names
the line and field, never the value. An empty capture fails too.

`assert_job_observability` takes the handler's `job_types()`, the exported spans and a Prometheus
scrape. Each kind needs a `worker_job_runs_total` sample above zero and a `job {kind}` span. The
runner registers zero-valued series at startup, so run one job of each kind first.

`assert_routes_traced` is the span-only check. It takes the router, the OpenAPI document and the
capture, sends one bodyless request per operation with `PLACEHOLDER_PATH_VALUE` in each path
parameter, and requires an `http.request` span with that operation's `http.route`. A 401 or any other
status passes as long as the span exists. A missing span names the operation.

`assert_jobs_traced` (feature `jobs`) runs each kind in `job_types()` once on a `WorkerRunner` over an
in-memory store and requires a `job {kind}` span with `job_kind`. A kind that fails still passes when
the runner opened its span. Pass `(kind, payload)` pairs for kinds that need more than `{}`.

`assert_dependency_readiness` takes the operations router, a `DependencyReadinessCase` naming the
readiness check, and a `DependencyFault` such as `postgres.fault()?`. It requires `/readyz` to pass,
stops the container, waits until `/readyz` answers 503 with that check failed, starts the container
and waits until readiness passes again. Start the fixture with a stable host port so the pool can
reconnect. Call it once per dependency container.

Tracing caches whether a callsite is enabled for the whole process, while a capture is local to one
thread. Initialize the global telemetry before the first capture, and run tests that capture one at
a time, for example behind a shared `tokio::sync::Mutex`. Generated backends show the wiring in
`tests/conformance.rs`. This crate re-exports `TraceCapture`.

## Scope

This crate provides fixtures and contract checks. Products still decide their limits, persistence,
error types, and policy. The helpers only check the behavior a product declares.

## Data subject service conformance

Enable `data-subject` and implement `DataSubjectConformanceAdapter` for an
isolated product fixture. Run the complete router, including authentication:

```rust,no_run
# #[cfg(feature = "data-subject")]
# async fn example<A: baukit_test::DataSubjectConformanceAdapter>(
#     router: &axum::Router, adapter: &mut A,
# ) -> Result<(), baukit_test::DataSubjectConformanceError> {
use baukit_test::{DataSubjectEndpoint, check_data_subject_conformance};

check_data_subject_conformance(DataSubjectEndpoint::Router(router), adapter).await?;
# Ok(())
# }
```

Use `DataSubjectEndpoint::BaseUrl(base_url)` for a listening service.
`assert_data_subject_conformance` takes the same arguments and panics on failure.
`DataSubjectConformanceError` names the failed requirement without exposing
lookup values, credentials, responses or adapter error messages.

Implement the adapter with plain `async fn` methods. Its `mint_token` method accepts
`DataSubjectTestClient` and requested scopes. Supply a primary allowed OAuth
client, another allowed client, a disallowed client and an API token. Its
`seed_subject` method accepts the operation kind, `DataSubjectTestSubject` and
an opaque reference. Return independent identifiers for matched subjects,
unmatched identifiers and subjects with legal restrictions. Return `None` only
when restrictions are unsupported. Matched exports must produce at least one
part. Use distinctive lookup values absent from export content.

`run_pending_work` drains the product's workers until the requests finish.
Keep workers under fixture control until this call so pending export downloads
can be tested. The checker never sleeps or polls for completion. It checks the
advertised operations through HTTP, including auth and scopes, validation,
replay, conflict, ownership, signed receipts and export digests. It scans every
response and decoded receipt for submitted lookup values. Unlisted operation
kinds are skipped. See the [adapter requirements](../../../docs/platform/data-subject-contract.md#8-conformance)
for the full contract. Storage and log privacy need separate product tests.

## Data subject client tests

Enable the `data-subject` feature for `DataSubjectTargetServer`. It binds an
ephemeral loopback port and uses the real `ReceiptSigner`. Register bearer
credentials with a client ID and scopes, then configure outcomes by opaque
subject reference. Every new POST returns pending; ordinary outcomes finish on
the first status GET. `PendingFor` adds pending polls without advancing on replay.

```rust,no_run
# #[cfg(feature = "data-subject")]
# async fn example() -> Result<(), Box<dyn std::error::Error>> {
use baukit_test::{DataSubjectOutcome, DataSubjectScript, DataSubjectFault, DataSubjectTargetServer};
use std::time::Duration;

let target = DataSubjectTargetServer::start().await?;
let token = target.register_token("test-bearer", "privacy-tool", ["data-subject.erase"]);
target.set_script("opaque-subject-reference", DataSubjectScript::new(
    DataSubjectOutcome::NotFound,
).with_fault(DataSubjectFault::ServerError { status: 503, times: 1 }))?;

let discovery = target.discovery();
let verifier = baukit_data_subject::ReceiptVerifier::from_discovery(&discovery)?;
let client_base_url = target.base_url();
# let _ = (token, verifier, client_base_url);
target.advance_time(Duration::from_secs(7 * 24 * 60 * 60))?;
# Ok(())
# }
```

Pass `base_url()` to the client under test. `set_default_script` sets the fallback.
Outcomes include category completion, no match, legal retention, failure, pending
polls and JSON exports. Export parts are numbered starting at one and include
signed digests and byte lengths. `DataSubjectTargetOptions` configures discovery
bounds, service identity and retention. `advance_time` exercises expiry and purge
without sleeping.

`DataSubjectFault` also supports rate limits with `Retry-After`, response delays,
unadvertised signing keys, incorrect key IDs, payload tampering, a signed wrong
subject reference and export digest mismatches. `push_fault` adds a fault to an
explicit subject script after POST to test polling or download retries. Delays
apply after processing, so retrying a timed-out POST reconciles the accepted
operation. `rotate_key` publishes a new current key, retains previous keys and
signs later completions with the new key.

`received_requests()` returns method, path, idempotency key, parsed JSON body and
the `DataSubjectTokenId` returned by registration. It never captures the bearer
credential. Observations have no `Debug` or serialization implementation; keep
their private bodies in memory. Tokens for the same client ID share operations
and replay records. Dropping the server shuts down its listener, connections and
delayed responses.

## Mock OAuth grants

`MockOidcServer` supports `refresh_token`, `authorization_code`, and
`client_credentials` at its discovered token endpoint. It does not serve an
interactive authorize endpoint. Use `issue_authorization_code(subject,
client_id, redirect_uri, code_challenge)` as the test's login step. Pass the
unpadded base64url SHA-256 challenge of a PKCE verifier, then exchange the code
with `client_id`, `redirect_uri`, and `code_verifier`. Each code expires after
five minutes and can be exchanged once. Failed proof or binding checks also
consume it. The access token has the client ID as its audience and `azp`, and
the refresh token works with `refresh_session`.

Use `register_client_credentials(client_id, client_secret, audience)` to
register a machine client. Send HTTP Basic authentication or the form's
`client_id` and `client_secret` with `grant_type=client_credentials`. The
response has a signed five-minute access token with the supplied audience,
client ID as its subject, and `azp` and `client_id` claims. It has no refresh
token. Unknown clients and incorrect secrets return `invalid_client`. The other
grants do not ask such a client for its secret.

Use `register_client(client_id, auth, audience)` for a client that must
authenticate for every grant and for introspection. `MockClientAuth` names the
one method the server accepts from it. Another method, a wrong secret or no
credential gets `invalid_client`.

```rust,no_run
# async fn example() -> Result<(), Box<dyn std::error::Error>> {
use baukit_test::{MockClientAuth, MockOidcServer};

let server = MockOidcServer::start().await?;
let cluster = MockOidcServer::start().await?;
server.trust_assertion_issuer(cluster.issuer(), cluster.jwks_url())?;
server.register_client(
    "orders-api",
    MockClientAuth::ClientAssertion {
        issuer: cluster.issuer().to_owned(),
        subject: "system:serviceaccount:shop:orders-api".to_owned(),
    },
    "orders",
)?;
# Ok(())
# }
```

A second `MockOidcServer` plays the issuer of the assertions. Mint one with
`cluster.claims(subject, server.issuer(), lifetime)` and `cluster.mint`. The
server checks the signature, issuer, audience, subject and expiry, and allows no
clock difference.

`rotate_client_secret` replaces a secret and refuses the old one at once.
`rotate_client_secret_with_overlap` accepts both until
`retire_previous_client_secret`. Keycloak's token endpoint answers a wrong secret
with 401 and `unauthorized_client`. `set_wrong_secret_answer` makes the fake do
the same.

The introspection endpoint reports a refresh token as inactive after
`revoke_session` or `reject_refresh`, and an access token once it expired. An
access token stays active after its session was revoked.

## Suite peers

Enable the `suite` feature for `suite::fixture`, `ScriptedSuiteReceiver` and
`InProcessSuitePeer`. Mount the other app's raw suite router on the in-process
peer before sending an exchange, delivery or revoke. It runs the real router
without opening a listening socket. Use the scripted receiver to check signed
bytes, response classes and timeouts over HTTP.

The crate embeds the JSON vectors and `SHA256SUMS` so published test kits can
load them without the Baukit checkout. Its copy lives in `src/suite/fixtures/v1`.
When updating the canonical `fixtures/suite-events/v1` directory, update this
copy too. The suite checksum test compares every packaged file with the canonical
version.
