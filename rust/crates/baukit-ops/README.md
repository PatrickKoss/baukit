# baukit-ops

`baukit-ops` builds the private operations router: liveness, readiness, Prometheus exposition, and
build information. Bind it to a separate listener from your public API.

```rust,no_run
use std::time::Duration;

use baukit_ops::{OpsRouter, ReadinessError, ReadinessRegistry, TrafficGate};
use baukit_telemetry::{DeploymentEnvironment, ProcessKind, ServiceIdentity, TelemetryBuilder};

# async fn example() -> Result<(), Box<dyn std::error::Error>> {
let identity = ServiceIdentity::new(
    "orders",
    ProcessKind::Api,
    env!("CARGO_PKG_VERSION"),
    option_env!("GIT_COMMIT").unwrap_or("unknown"),
    DeploymentEnvironment::Local,
);
let telemetry = TelemetryBuilder::new(identity.clone()).init()?;

let readiness = ReadinessRegistry::new();
readiness.register_fn("database", Duration::from_secs(2), || async {
    // Ping the database. The error text is returned by /readyz, so keep it public-safe.
    Ok::<_, ReadinessError>(())
})?;
readiness.register_diagnostic_fn_default("upstream_latency", || async {
    Ok::<_, ReadinessError>(())
})?;

let traffic = TrafficGate::new();
let app = OpsRouter::new(identity, telemetry.prometheus_handle().clone())
    .with_readiness(readiness)
    .with_traffic_gate(traffic.clone())
    .into_router();
# let _ = app;
# Ok(())
# }
```

## This router has no authentication

There is no auth and no CORS policy on any of these endpoints, and adding them is not planned.
`/metrics` exposes your entire metric surface and `/readyz` names your dependencies and why they are
failing. Bind the router to a private listener that ingress cannot reach. Mounting it on a public
router is the mistake this crate can neither detect nor prevent.

Readiness error text lands in an HTTP response. `ReadinessError` strips control characters,
normalizes whitespace, and bounds length, but it cannot know which of your strings are secret. Build
messages from static text, never from a provider payload or a raw driver error.

## Endpoints

- `GET /healthz`: process liveness. Answers "is this process running", nothing more.
- `GET /readyz`: every registered check, run concurrently, plus the manual `TrafficGate`.
- `GET /metrics`: renders the `PrometheusHandle` that `baukit-telemetry` created.
- `GET /buildinfo`: service name, version, commit, Rust version.

## Daily maintenance

The feature `maintenance` runs the purges of a product. Merge the `purges` of each crate whose tables you
migrated, and add your own with `with`:

```rust,ignore
let purges = Purges::new()
    .with_all(baukit_auth::purges(&pool))
    .with_all(PostgresJobStore::new(pool.clone()).purges(FINISHED_JOB_RETENTION));
let maintenance = Maintenance::new(pool.clone(), purges);
```

`MaintenanceJob` runs it daily in a `baukit-jobs` worker. Without a worker, call `Maintenance::run` from a
binary that a CronJob starts. A failed purge does not stop the others. The run counts deleted rows and outcomes
by table.

Each purge runs on the pool it was built with. The pool of `Maintenance` only looks up which tables exist. So a
purge can have a login of its own, see the README of baukit-audit. Every login needs `SELECT` and `DELETE` on the
tables it purges.

## Rotating data keys on request

The `data-keys` feature has `keys_admin::rotate_keys_router(rings, token)`, which serves
`POST /admin/keys/rotate` for a `LiveSecret` bearer token. The body is `{"ring":"browser_sessions"}`.

| Answer | Meaning |
|---|---|
| 202 `{"rotation":"accepted"}` | the next pass of the rotation makes a new key |
| 200 `{"rotation":"already_running"}` | a rotation is under way, nothing changed |
| 404 | no ring has that name |
| 401 with `WWW-Authenticate: Bearer` | the token is missing or wrong |
| 503 | the key store or, with an audit log, the audit store does not answer. Nothing was requested if the code is `audit_unavailable` |

`keys_admin::audited_rotate_keys_router(rings, token, audit)` records each call that has the right token in a
`baukit_audit::AuditEvents` before it asks for the rotation. The event is `config_changed` with the key
`rotate_keys:<ring>` and the actor `ops-admin-token`. It records the attempt, so a ring that does not exist or
already rotates has an entry too.

Any `KeyRotationRequests` works as `rings`, and `PostgresKeyRingStore` is one. Merge the router behind a
rate limiter, and only when a token is configured.

## Gating versus diagnostics

A gating check that fails makes the process unready and takes it out of the load balancer. A
diagnostic check is reported in the response body and never does that.

The distinction exists because not every dependency should be able to stop your service. A database
you cannot query means you cannot serve requests, so it gates. A slow non-essential upstream is worth
seeing on the endpoint, but making it gate hands that upstream the power to take your whole fleet out
of rotation. Register it with `register_diagnostic_fn_default` and read it on the endpoint instead.

`TrafficGate` is the manual override, for draining a process ahead of a deploy without killing it.

Some dependencies must accept the process at startup, but a later refusal must not stop a process that
works. A rotated credential for another service is one. Record the results of a background loop in a
`BackgroundProbe`, then register `first_success()` as the gating check and `latest()` as a diagnostic
check under another name. `first_success()` stays green once a probe passed. Neither check calls the
dependency, so the result is as old as the loop's interval at most. Alert on
`readiness_check_status` of the diagnostic check.

Checks run concurrently and each carries its own timeout, so `/readyz` costs about as long as its
slowest check rather than the sum. `DEFAULT_READINESS_TIMEOUT` is two seconds.

## PostgreSQL pool

With the `sqlx-postgres` feature, build the pool with `baukit_ops::connect_pool(&database)` (or
`connect_pool_lazy`) from a `baukit_config::DatabaseConfig` instead of a hand-built `PgPoolOptions`.
It applies the pool size, acquire timeout, `max_lifetime` and `idle_timeout`, and sends
`statement_timeout`, `lock_timeout` and `idle_in_transaction_session_timeout` as startup parameters,
so every connection runs with them. A query that hits the statement timeout fails with SQLSTATE
`57014` and its connection goes back to the pool. `pool_options` and `connect_options` return the
two halves if you need to adjust them.

A query that a timeout or a disconnected client drops leaves its statement in flight. Its connection
then has `statement_timeout` plus 5 seconds to answer, 34 seconds by default. The generated worker sets
`statement_timeout` to the job timeout, so its limit is 605 seconds by default. After that the
connection closes and frees its place in the pool. When the network cuts every busy connection of an API
at once, its requests end at `http.request_timeout`, so the places they held are free 64 seconds after
the cut by default. A task that waits for a statement without a limit of its own keeps its place, like
`KeyRotation::run`.
An idle connection that died costs the request that takes it the `acquire_timeout`, and leaves the pool
then. `pool_options` sets `after_release` for the first rule. A callback of your own replaces it, and a
hand-built pool does not have it. When the network drops a connection after its last answer, no limit
applies: sqlx pings it before it returns, until TCP gives up, on Linux after about 15 minutes. A
statement larger than the socket's send buffer, such as one with large bind parameters, can hold a dead
connection for as long, because sqlx sends the rest before it closes.

Then use `baukit_ops::acquire` in place of `PgPool::acquire` and
`baukit_ops::begin` in place of `PgPool::begin`, then pass `&mut *connection` to queries you would
have run against `&PgPool`. Those record pool wait duration and acquisition timeouts.

Queries handed a bare `&PgPool` bypass acquisition metrics. SQLx exposes no hook that can observe an
implicit executor acquisition, so this is a real limitation rather than an oversight. The periodic
pool gauges from `spawn_pool_metrics_sampler` are unaffected.

## Rotating database credentials

`connect_options` reads the login from `DatabaseConfig::credentials`: the URL, a username and
password, or a username and a client certificate. A pool keeps the options it was built with, so the
process that builds a long-lived pool runs `refresh_credentials` for it in a `TaskSupervisor`:

```rust,ignore
let pool = baukit_ops::connect_with_backoff(&database, config.startup.budget).await?;
let (refreshed, token) = (pool.clone(), shutdown.child_token());
tasks.spawn("database-credentials", RestartPolicy::Restart { max_restarts: 3 }, move || {
    let (pool, database, shutdown) = (refreshed.clone(), database.clone(), token.clone());
    async move { baukit_ops::refresh_credentials(&pool, &database, &shutdown).await }
});
```

The configuration must come from `ConfigLoader::load_reloadable`, and
`baukit_runtime::reload_secrets` must run. Within 5 seconds of a reload the loop builds new options
from the current values and calls `PgPool::set_connect_options`. Open connections stay until
`max_lifetime` ends them. A pool that the server refused in between recovers on its next connection.
The loop ends on shutdown and when the pool closes. Close the pool only after shutdown, because the
supervisor treats an earlier end as a failure. The heartbeat is
`background_loop_last_success_timestamp_seconds{loop="database_credentials"}`.

A certificate whose key does not belong to it never reaches the pool. The loop logs a warning and
keeps the last options that worked. Each time the crate builds options with a client certificate, it
reports the lifetime as `credential_issued_timestamp_seconds` and
`credential_expiry_timestamp_seconds` with `credential="DATABASE_CLIENT_CERTIFICATE"`.

Set `sslmode=verify-full` and `sslrootcert` in the URL. SQLx defaults to `prefer`, which does not
check the server's certificate.

## Waiting for PostgreSQL at startup

`baukit_ops::connect_with_backoff(&database, config.startup.budget)` connects like `connect_pool`
but retries while the server is not there yet: connection refused, DNS and other I/O errors, pool
timeouts, and SQLSTATE `57P03`, `57P01` and `53300`. Wrong credentials, a missing database, TLS and
URL errors fail on the first attempt. Each retry logs a warning with the attempt and the delay.
Every attempt uses the current credentials.
After the budget (60 s by default, `startup.budget` in config) it returns
`StartupError::BudgetExhausted` with the last error. Keep the budget inside the startup probe window.

Migration binaries call `baukit_ops::connect_for_migrations(&database, config.startup.budget)`. It
retries the same way and opens a single-connection pool that keeps `lock_timeout` and turns
`statement_timeout` and `idle_in_transaction_session_timeout` off, also when the role or the database
sets them, so a long migration step is not cancelled at the request limit. Run the migrator on the
returned pool.

If another role owns the database and the login may act as it, that pool runs as the owner. A
migration under one of two logins that take turns then leaves tables that the other login may alter.
A superuser stays itself. Give the migration a direct URL, because a pooler in transaction mode
spreads one session over several server connections.

Call `baukit_ops::repair_invalid_indexes(&pool)` after `Migrator::run`, also when the run failed. A
`CREATE INDEX CONCURRENTLY IF NOT EXISTS` that was interrupted leaves an invalid index, which the next
run skips and records as applied. The function works on the current schema:

- It rebuilds invalid indexes with `REINDEX INDEX CONCURRENTLY`.
- It drops the `_ccnew` and `_ccold` indexes that an interrupted `REINDEX` left.
- It leaves an index alone while another session builds it, and lists it in `IndexRepair::building`.
- It fails with `IndexRepairError::StillInvalid`, which names each index that it could not repair, for
  example a unique index over duplicate rows or an index of a role that the login may not act as.

Migrate programs that run at the same time repair one after the other. The configured `lock_timeout`
applies to the repair too, so a transaction that stays open longer makes it fail, and the next run
tries again. An invalid index of a partitioned table is not touched, because it becomes valid only
once every partition has its index attached.

Both use `baukit_resilience::startup::retry_within`, the shared loop, and log each retry with
`tracing`. `StartupError` and `RetryAttempt` are re-exported here.

## Scope

The crate assembles and serves the endpoints. It does not decide what "ready" means for your product,
own the listener, or install a metrics recorder; `baukit-telemetry` owns the recorder and
`baukit-runtime` binds the listener.

## Readiness metrics

Each `/readyz` run sets `readiness_check_status{check}` to `1` for a check
that passed and `0` for one that failed or timed out. A failed check logs
`readiness check failed` at `warn` with `check` and `status`; the error text
goes to `debug`. Check tasks run in the request's span.
