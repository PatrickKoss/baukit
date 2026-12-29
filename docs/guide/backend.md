# Build on the generated backend

`baukit new --backend` gives you a Rust workspace split into ports and adapters, with an items
resource wired end to end. This page shows where each layer lives, how a request travels through
it, and the steps to add your own resource. At the end you can add an endpoint that stays owner
scoped, appears in the OpenAPI document and passes the drift test.

## Layout

The template is `templates/backend/backend/`. In a product named `notes`:

| Crate | Holds | Depends on |
| --- | --- | --- |
| `notes-domain` | Entities such as `Item`, and limits. No framework code. | nothing baukit |
| `notes-ports` | Traits such as `ItemRepository` and `UserRepository`. | domain |
| `notes-services` | Use cases such as `ItemService`, built on the port traits. | domain, ports |
| `notes-api` | axum handlers, DTOs, `routes`, `finalize_api` and `openapi_document`. | services, `baukit-http`, `baukit-openapi` |
| `notes-postgres` | sqlx adapters for the ports. | ports, sqlx |
| `notes-worker` | Job handlers, with `--worker`. | services, `baukit-jobs` |
| `notes-mcp` | MCP tools, with `--mcp`. | services, `baukit-mcp` |
| `notes-bin` | Binaries `api`, `migrate`, `openapi` and `worker`, config and composition. | everything |

Migrations live in `backend/migrations`, the integration tests in `backend/tests`, and the fuzz
targets in `backend/fuzz`. [ADR 0009](../adr/0009-hexagonal-generated-backend.md) records the
split.

## How a request is served

`notes-bin/src/bin/api.rs` loads config through `ConfigLoader`, starts telemetry with
`TelemetryBuilder`, connects the adapters, and calls `compose_api`. The composition puts
authentication and the rate limiter around `routes(state)` from the API crate, then
`finalize_api` adds the baukit HTTP layers last, so CORS, request IDs and
`Cache-Control: private, no-store` cover 401 and 429 answers too.

Merge every route inside `compose_api`, before `finalize`. axum applies a layer only to the routes
that exist when it is added, so a route merged later has no HTTP metrics, no access log and no
request ID, and a canary that watches `http_requests_total` does not see it. The generated test
`every_route_is_limited_capped_and_hardened` fails for such a route when the OpenAPI document or
`late_routes` lists it.

`ConfigLoader::load::<ProductConfig>()` stacks three sources: the serialized
`ProductConfig::default()`, then `config/local.toml`, then `<PREFIX>__*` environment variables. A
key you leave unset keeps the product's own default at every level, so
`NOTES__SUITE__ALLOW_LOOPBACK=true` does not reset a `suite.identity_claim` your `Default` sets. The
product config derives `Serialize` for this. Secret fields such as `Option<Secret<String>>` do not
serialize, so mark them `#[serde(skip_serializing)]`. Environment keys arrive lowercased, so keep
field names snake_case.

Two tests in `backend/tests/config_loader.rs` cover the configuration:

- `effective_configuration` compares the settings with two snapshots in `backend/tests/snapshots/`.
  `integration__config_loader__effective_settings.snap` lists every setting in local.
  `integration__config_loader__effective_changes.snap` lists what staging and production change, and
  what each section changes when it is present but empty. A changed default fails the test, whether
  you or a baukit release changed it. Run it with `INSTA_UPDATE=always` and read the diff before you commit it. Secrets print as `[redacted]`.
- `every_setting_loads_from_its_environment_variable` sets each key through its variable. A new list
  fails until `config_loader` registers it with `environment_collection`.

A setting whose name starts with `allow_` turns a check off, so a process with one set to true refuses
to start in staging and production. If you need it there, register it in `config_loader` with
`allow_outside_local(path, reason)`.

Outside local the process also stops when the URL of PostgreSQL or Redis is missing or points at
localhost. Each binary says which one it needs with `requires_database()` and `requires_redis()`. A
database proxy in the same pod needs `allow_outside_local("database.url", reason)`.

A variable or secret file under the prefix that nothing reads, such as `NOTES__HTTP__PROT`, does not stop
the process. The startup log has one warning with the names of these keys, never the values. If other code
reads the variable, declare it with `read_elsewhere(path, reason)`. Every binary also takes
`--check-config`, which loads the configuration, fails on such a key and exits without a connection. The
gate's `deploy-config` step runs it for each process of each overlay, with placeholder secrets. A secret
with a special format gets its placeholder in `deploy/config-check.toml`:

```toml
[placeholders]
NOTES__PUSH__SENDER = "mailto:placeholder@example.com"
```

`serve_listener_pair` from `baukit-runtime` runs two listeners. The API listens on 8080. The ops
listener on 9090 serves `/healthz`, `/readyz`, `/metrics` and `/buildinfo` and has none of the
public layers. [ADR 0011](../adr/0011-separate-api-and-ops-listeners.md) explains why.

## Overload and shutdown

The HTTP layers bound every wait:

- A request that gets no concurrency permit within 1 s (`HttpOptions::with_queue_timeout`) is shed
  with `503 unavailable` and `Retry-After: 1`, and counts in
  `http_requests_shed_total{reason="concurrency"}`.
- Every request carries a deadline of its start plus `http.request_timeout`.
  `baukit_http::current_deadline()` returns it, and `GuardedClient` caps outbound timeouts with
  it. The `route_timeout(duration)` layer tightens it for one route and answers `504` on expiry.
- `ServerOptions` closes connections that send no headers within 10 s or sit idle for 60 s, and
  caps open connections at 4096. `baukit_runtime::serve_tls` (feature `tls`) applies the same limits
  to a listener that terminates TLS itself, and its header limit also bounds the TLS handshake. An
  API behind an ingress does not need it.
- `ApiError::unavailable(retry_after)` answers `503` with `Retry-After` when a dependency is down
  inside a request. Add `.with_cause(error)` so that the log says why. Clients then hold back only that route. Add `.service_wide()` when every route fails
  for the same reason, see [who returns 503](../platform/resilience-contract.md#who-returns-503).

`api.rs` builds the shutdown token with `ShutdownToken::with_budget(DrainBudget::new(drain_timeout,
request_timeout)?)`. The budget fails at startup unless the request timeout plus a 3 s flush
reserve fits inside `shutdown.drain_timeout`, which defaults to 35 s. The listener drain and
supervised tasks stop when only the reserve is left. The telemetry flush runs in `run_flush`, the
one call that may use the reserve.

The `baukit-app` chart derives `SHUTDOWN__DRAIN_TIMEOUT` from the pod grace period. The API
default is `api.terminationGracePeriodSeconds: 45` minus the 5 s preStop sleep minus 5 s, so
35 s. With the default request timeout and preStop sleep, the API needs a grace period of at
least 44 s. The [overload and drain migration guide](../migrations/http-overload-and-drain.md)
has the details.

`examples/minimal-api` is the same composition in one small crate, without auth or a database.
Its `src/main.rs` and `src/lib.rs` are the shortest working reference:

```rust
// examples/minimal-api/src/lib.rs
pub fn api_router(
    state: AppState,
    config: &HttpConfig,
    environment: Environment,
) -> Result<Router, HttpOptionsError> {
    let router = Router::new()
        .route("/notes", post(create_note).get(list_notes))
        .route("/notes/{id}", get(get_note))
        .route("/fail", get(fail_validation))
        .with_state(state);
    Ok(finalize(
        router,
        HttpOptions::from_config_in(config, environment)?,
    ))
}
```

## Configuration

Config comes from `config/*.toml` and environment variables with the product prefix, two
underscores between levels: `NOTES__DATABASE__URL`. `NOTES_ENVIRONMENT` picks the environment
and defaults to `local`. Without a database URL the API falls back to an in-memory repository.
Migrations run only through `make migrate`, never at startup. They log in as the owner of the tables, and every
other process as `<app>_app`, which can read and write rows but not change a table. A variable or secret file under the prefix
that no field reads is in `BaukitConfig::unknown_keys`, and the startup log names it. Declare a key that your
own code reads with `ConfigLoader::read_elsewhere(path, reason)`.

At startup the API retries PostgreSQL, Redis and the identity provider for `startup.budget`
seconds, 60 by default, with jittered backoff, then fails. Keep it inside your startup probe
window. Failed attempts in the first 2 s log at DEBUG, since a new pod is often refused until its
NetworkPolicy is in effect. Later ones log at WARN, and a connect that needed retries logs one INFO
line "connected after retries" with the fields `attempts` and `elapsed_s`. `startup` is a reserved
top-level key, so a product field of that name stops receiving values. Pools come from `baukit_ops::connect_with_backoff(&config.database, budget)`, which also
sends the session timeouts from `DatabaseConfig`:

| Key | Default (seconds) |
| --- | --- |
| `database.statement_timeout` | 29, must stay below `http.request_timeout` |
| `database.lock_timeout` | 5 |
| `database.idle_in_transaction_session_timeout` | 60 |
| `database.max_lifetime` | 1800 |
| `database.idle_timeout` | 600 |

### Log in to PostgreSQL

By default `database.url` carries the user and password. To keep the login apart from the URL, set
`database.credentials.method` and leave the user and password out of the URL. Startup fails when the
URL has them too.

| `database.credentials.method` | Further keys |
| --- | --- |
| `url`, the default | none |
| `password` | `username`, `password` |
| `client_certificate` | `username`, `cert`, `key`, both PEM text |

Each key can be a file in the secrets directory, for example
`NOTES__DATABASE__CREDENTIALS__PASSWORD`. Write the password as it is. It needs no URL escaping.

Use `sslmode=verify-full` with a CA file in every deployed environment. Only then does the client
check that it talks to your server before it sends a password:
`postgres://db.example.com/notes?sslmode=verify-full&sslrootcert=/etc/notes/db-ca.crt`. The URL
default is `prefer`, which accepts any certificate and falls back to plain text.

A running process follows rotated files when two tasks run. `baukit_runtime::reload_secrets` reads the
files, and `baukit_ops::refresh_credentials` gives the pool new connect options. The generated API and
worker start both. `connect_database` in `notes-bin/src/lib.rs` connects a pool and runs the second
task for it in the `TaskSupervisor`. Build every long-lived pool with it, for example a separate one
for the job listener, and pass the configuration that belongs to that pool. The `migrate` binary and
one-shot jobs call `baukit_ops` directly, since they end before a rotation matters.

Open connections keep the old login until `database.max_lifetime` ends them, so keep the old password
or certificate valid for that long. If the server refuses the old login earlier, new connections fail
until the new value arrives, and then the pool recovers without a restart. A wrong password at startup
still fails at once.

The process reads the CA file again only when the URL or the login changes, or when it restarts.

### Session timeouts of migrations

The `migrate` binary uses `connect_for_migrations`, which sends `lock_timeout` and turns
`statement_timeout` and `idle_in_transaction_session_timeout` off. On shared platform Postgres the
pooler drops the parameters that the API sends, so set them on the database as the
[component's README](../../deploy/platform/components/tenant-database/README.md#database-timeouts) shows.

If another role owns the database and the login is a member of it, the connection acts as the owner.
On shared Postgres only the migration login of a tenant database is a member, and the logins of the API and
the worker cannot change tables. Run
migrations on a direct connection and not through the pooler.

After the migrations the binary calls `repair_invalid_indexes`. It rebuilds indexes that an interrupted
`CREATE INDEX CONCURRENTLY` left invalid, and exits with an error that names an index it cannot rebuild.

## Add a resource

Follow the items resource. Each step names the template file to copy from.

1. Domain. Add the entity to `notes-domain/src/lib.rs`, from `__app__-domain/src/lib.rs`.
2. Port. Add a repository trait to `notes-ports/src/lib.rs`. Every method that reads or writes
   tenant data takes `owner_id`, like `ItemRepository::get(owner_id, id)`. Methods return
   `impl Future<Output = ..> + Send`, and adapters implement them with `async fn`.
3. Migration. Add `backend/migrations/NNNN_<name>.sql`. Migrations are forward only. [Undo a release with migrations](undo-release-with-migrations.md) says how to go back.
4. Adapter. Implement the trait in `notes-postgres`. Put the owner in the `WHERE` clause:

   ```sql
   -- templates/backend/backend/crates/__app__-postgres/src/lib.rs
   SELECT id, owner_id, name FROM items WHERE owner_id = $1 AND id = $2
   ```

   Loading by id and comparing the owner in Rust is a finding.
5. Service. Add the use case to `notes-services` as a struct generic over its port, like
   `ItemService<R>` holding `Arc<R>` with `R: ItemRepository`.
6. Handler. Add the handler and DTOs to `notes-api/src/lib.rs` and register the route inside
   `routes`. Take `principal: Principal` for the owner and return `ApiError` for failures.
   Annotate it with `utoipa::path` and add it to `openapi_document`. In a backend with sign-in,
   [add its rule](auth.md#say-who-may-use-each-route) to `ROUTES` in `notes-api/src/access.rs`.
7. Wire it. Add an associated type for the port to `ApiPorts` in `notes-api`, set it on
   `ProductPorts` in `notes-bin/src/compose.rs`, add the service to `ApiState`, and build it in
   `Backend::connect` in `notes-bin/src/bin/api.rs`, next to `ItemService::new`.
8. Regenerate and test:

   ```sh
   make openapi          # rewrites backend/openapi.json and, with sign-in, backend/permissions.json
   make openapi-client   # rewrites the TypeScript declarations
   make test             # includes the Docker-backed tests
   ```

Every route that takes an id needs a test where a second principal is denied. The
`baukit-add-endpoint` agent skill has the full checklist.

## Build and test

`make lint`, `make test` and `make run` call cargo through `scripts/rust-builder.sh`. The script
prints the Rust version that `mise.toml` pins and runs cargo with it. In a shell without that
version it goes through mise, then through rustup, and fails when neither is installed. Your own
targets get the same with `$(CARGO)` from `make/baukit.mk`.

The integration tests of `notes-bin` are modules of one program, `backend/tests/main.rs`. Cargo
links each `[[test]]` target with every dependency of the crate, so a second program costs link time
and disk space on every change. For a new test file, add a `mod` line to `main.rs`. Helpers that
several files use go into `backend/tests/support/`, and a test imports them from `crate::support`.
Run the tests of one file by its module name:

```sh
cargo test --manifest-path backend/Cargo.toml --test integration openapi_drift
```

All modules share one process under `cargo test`. Telemetry installs process-global recorders, so take
the Prometheus handle from `support::telemetry` instead of a second `TelemetryBuilder`. The
`test-programs` rule of `baukit check` prints a note when a crate links more than ten test programs. It fails on a
test or source file without a `mod` line, because Cargo would never compile it.

### Build the router on one port set

The API is generic over `ApiPorts`, so rustc compiles every route again for each type that a test passes as
the ports. Much of that work runs on one core, so a machine with more cores doesn't shorten it. Follow two rules
to keep the test build short:

- **One function that builds the router.** Put a plain function without type parameters into `backend/tests/support/`. It
  takes the state and returns the `Router`. Every test calls it. A generic
  `fn router<P: ApiPorts>(...)` compiles the whole API again for each `P`.
- **One port set per test program.** `TestPorts` in `support/ports.rs` serves every test. Each port that tests
  swap is an enum with one variant per adapter, such as `TestItems::InMemory`, `TestItems::Postgres` and
  `TestItems::Failing`, and implements the port by matching. For a new fake add a variant, not a second
  `impl ApiPorts`. The `test-programs` rule of `baukit check` fails on a test program with more than one.

`TestPorts` has a fixed clock by default, so a test that needs the system clock asks for `TestClock::System`. Otherwise a
test passes on a time that its author didn't expect.

### Hide the type of each handler

In a backend with many routes, deep services and several port sets, register each handler that is generic over the
ports through `baukit_http::erased`:

```rust
use axum::routing::get;
use baukit_http::erased;

Router::new().route("/notes", get(erased(list_notes::<P>)).post(erased(create_note::<P>)))
```

axum wraps a handler in a chain of types, and rustc proves for each of them that the handler's whole future is
`Send`, with every service and database future inside. Without `erased` it does that for each handler and each
port set. With `erased` all handlers of one state type reach axum as the same type, so rustc proves the chain once
per state type.

The gain depends on the number of routes and port sets and on the depth of the code behind a handler. A freshly
generated backend with 10 such handlers gains nothing, its test build after a changed function takes 7 s either way.
Time that build in your backend before and after, and keep `erased` if it helps. Each request pays for one more
allocation of a few bytes and one more dynamic call, 14 to 22 ns when measured on an 8-core workstation. A handler
without type parameters is compiled once in its own crate, so leave it as it is.

`erased` doesn't change extractors, answers, layers or the OpenAPI document. It also doesn't replace the two rules
above, because rustc still compiles each handler once for every port set.

### Check that a second build compiles nothing

Run the test build twice without a change in between:

```sh
cargo test --manifest-path backend/Cargo.toml --workspace --no-run
cargo test --manifest-path backend/Cargo.toml --workspace --no-run
```

The second run must print no `Compiling` line. If it does, add `-v`, and the `Dirty` lines name the reason. A
common one is a `build.rs` that prints `cargo:rerun-if-changed` for a file
that doesn't exist. Cargo then runs the script every time and rebuilds each crate above it, the test program
included.

### Debug info

`backend/Cargo.toml` sets how much debug info each profile keeps:

| Profile | Your crates | Dependencies |
| --- | --- | --- |
| `dev` | line tables, so a backtrace names file and line | none |
| `test` | none | none |
| `debugger` | all | all |

A failing test still names the file and line of the panic, because the panic message holds them. For
line numbers in the rest of a backtrace, or to step through a test in a debugger, use the third
profile. It builds everything again into `backend/target/debugger`:

```sh
RUST_BACKTRACE=1 cargo test --manifest-path backend/Cargo.toml --profile debugger --test integration openapi_drift
```

## Errors and the wire contract

Handlers return `baukit_http::ApiError`: built with `validation`, `not_found`, `conflict`, `internal` and the
other constructors. The body is one envelope:

```json
{ "error": { "code": "validation_failed", "message": "...", "requestId": "...", "details": [] } }
```

Source: `examples/minimal-api/tests/service.rs`. JSON names are camelCase.
[ADR 0012](../adr/0012-http-wire-contract.md) is the full contract.

## OpenAPI drift

The `openapi` binary writes `backend/openapi.json`. `backend/tests/openapi_drift.rs` fails when
the committed file differs from `openapi_document()`, and when a name is not camelCase:

```rust
// templates/backend/backend/tests/openapi_drift.rs
#[test]
fn committed_openapi_has_no_drift() {
    baukit_test::assert_openapi_no_drift(
        &openapi_document(),
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../openapi.json"),
    );
}
```

Add names a standard fixes, such as `access_token`, to `STANDARD_DEFINED_NAMES` in that file.
Each path in `openapi.consumers` gets declarations from `baukit generate openapi-client`. The
product's `docs/openapi-drift.md` covers the CI job.

## Response contract

`backend/tests/support/openapi_responses.rs` holds `conforming(router, document)`. It wraps a
router so that every response to a documented operation goes through
`baukit_test::assert_response_matches_openapi`, error envelopes, 413 and 429 included. It closes
every object schema that does not set `additionalProperties`, so a field the document does not
declare fails the test. The composed suites in `backend/tests/composed/` and
`backend/tests/conformance.rs` send their requests through it. Wrap the routers of your own API
tests the same way; routes outside the document pass through.

## The clock of the app and the clock of PostgreSQL

The two clocks differ in a cluster. `baukit_test::check_clock_skew` runs a repository test with the app clock
one minute behind the database clock and one minute ahead of it. The test takes the `SkewedClock` and builds
its service with it. `backend/tests/postgres_integration.rs` shows it. Use it for every repository that
compares a time from the app with `now()` in SQL.

## In-memory store against PostgreSQL

`backend/tests/adapter_vs_fake.rs` runs the same random command sequences against
`PostgresItemRepository` and `InMemoryItemRepository` with `baukit_test::assert_differential`
and fails on the first result that differs, with the shrunk sequence. It needs Docker and runs
under `--include-ignored`. When you add a repository method, add a command for it; when you add
an in-memory port, give it a test of the same shape.

## Feature flags

`flags.toml` starts empty. The backend reads flags through `feature_flags`, which returns a
`baukit_flags::Flags` and puts it into the router as an `Extension<Arc<Flags>>`. With
`flags.ofrep_url` (`<PREFIX>__FLAGS__OFREP_URL`, which the chart sets) it asks flagd over OFREP.
Without it, `BAUKIT_FLAG_<KEY>` environment variables override the code default. The web and
mobile apps wrap the tree in `AppFlags` from `src/flags.tsx`, so `useFlag` from
`@baukit/flags-core` works in any component. Declare each flag in `flags.toml`, run
`baukit generate flags`, and `baukit check flags` keeps code and file in step.

## Outbound calls

Outbound HTTP goes through `baukit-egress`. Do not build a raw `reqwest::Client`.
[ADR 0016](../adr/0016-outbound-http-through-egress.md) explains the allowlist and the private
address rules.

## Reference

- `templates/backend/backend/`
- [`examples/minimal-api`](../../examples/minimal-api/README.md)
- [`baukit.toml` reference](manifest.md)
- [Migration: overload shedding and the drain budget](../migrations/http-overload-and-drain.md)
- [Migration: startup budget and PostgreSQL timeouts](../migrations/startup-budget-and-postgres-timeouts.md)
- [ADR 0009: hexagonal generated backend](../adr/0009-hexagonal-generated-backend.md)
- [ADR 0011: separate API and ops listeners](../adr/0011-separate-api-and-ops-listeners.md)
- [ADR 0012: HTTP wire contract](../adr/0012-http-wire-contract.md)
- [ADR 0016: outbound HTTP through egress](../adr/0016-outbound-http-through-egress.md)
- [ADR 0029: observability contract](../adr/0029-observability-contract.md)
- [ADR 0031: OpenAPI mirrors](../adr/0031-openapi-mirrors.md)
