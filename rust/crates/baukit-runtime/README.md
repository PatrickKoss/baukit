# baukit-runtime

`baukit-runtime` owns what an entire process needs regardless of what it serves: shutdown signaling,
a bounded drain, supervised background tasks, build identity, and binding the public and operations
listeners. Products keep their configuration, routes, and application state.

```rust,no_run
use std::{sync::Arc, time::Duration};

use axum::Router;
use baukit_runtime::{
    ProcessKind, RestartPolicy, ServiceInfo, ShutdownOrder, ShutdownToken, TaskSupervisor,
    build_info, serve_listener_pair_with_shutdown_order,
};
use baukit_telemetry::{DeploymentEnvironment, TelemetryBuilder};
use tokio::net::TcpListener;
# async fn run_outbox_until(_: ShutdownToken) {}
# fn product_routes() -> Router { Router::new() }
# fn operations_routes() -> Router { Router::new() }

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let service = ServiceInfo::new(
        "orders",
        ProcessKind::Api,
        build_info!(),
        DeploymentEnvironment::Local,
    );
    let telemetry =
        Arc::new(TelemetryBuilder::new(service.telemetry_identity().clone()).init()?);

    let shutdown = ShutdownToken::new(Duration::from_secs(30));
    let signal_task = shutdown.spawn_signal_listener();

    let mut workers = TaskSupervisor::new(shutdown.clone());
    let worker_shutdown = shutdown.child_token();
    workers.spawn("outbox", RestartPolicy::Restart { max_restarts: 3 }, move || {
        let worker_shutdown = worker_shutdown.clone();
        async move { run_outbox_until(worker_shutdown).await }
    });

    let api = TcpListener::bind("127.0.0.1:0").await?;
    let ops = TcpListener::bind("127.0.0.1:0").await?;
    let listener_result = serve_listener_pair_with_shutdown_order(
        api,
        Router::new().merge(product_routes()),
        ops,
        Router::new().merge(operations_routes()),
        shutdown.clone(),
        ShutdownOrder::OpsOutlivesApi,
    )
    .await;

    shutdown.trigger();
    let _ = workers.join().await;

    // Telemetry shutdown is synchronous; keep it off the async executor.
    let telemetry_for_flush = Arc::clone(&telemetry);
    shutdown
        .run_during_drain(async move {
            tokio::task::spawn_blocking(move || telemetry_for_flush.shutdown()).await
        })
        .await???;

    signal_task.abort();
    listener_result?;
    Ok(())
}
```

## Draining on a deadline

`ShutdownToken::new` takes the maximum time the process may spend draining, and every piece of
shutdown work shares that one budget. Not a per-task timeout: one deadline for all of it.

An orchestrator sends SIGTERM and then kills the container after its own grace period. A process that
gives each of six shutdown steps thirty seconds can spend three minutes shutting down and get SIGKILLed
partway through, which is exactly the ungraceful exit the sequence was supposed to avoid. Sharing one
deadline means the process finishes what it can and exits on its own terms.

`run_during_drain` runs asynchronous cleanup inside that budget. `on_drain` registers a fast
synchronous hook that fires once on the first `trigger`, before cancellation wakes async work. That
hook is the seam for closing a `baukit_ops::TrafficGate` with no watcher task and no dependency from
runtime onto ops.

Build the token with `ShutdownToken::with_budget(DrainBudget::new(drain_timeout, request_timeout)?)`
in a service that flushes telemetry at the end. `DrainBudget::new` refuses a drain timeout that cannot
fit one full request plus the 3 second flush reserve, so a misconfigured pod fails at startup instead
of losing its last spans at SIGKILL. Listener drain, `TaskSupervisor::join` and `run_during_drain`
stop when only the reserve is left. `run_flush` may use the reserve, so call it once, last, for the
telemetry flush.

## Connection limits

The listeners serve through hyper-util with a timer, so `ServerOptions` can bound each connection: a
10 second header read timeout (a client that sends half a header gets disconnected instead of holding
a socket forever), a 60 second idle timeout, and at most 4096 open connections. Pass them through
`serve_listener_pair_with_options`, or use `serve` for a single listener. HTTP/1.1 also applies the
header read timeout while a keep-alive connection waits for its next request, so a proxy in front
should close idle upstream connections sooner than that.

## TLS listener

A process normally serves plain HTTP behind an ingress that terminates TLS. When the process itself
must speak HTTPS, such as a fake provider whose clients refuse plain HTTP, turn on the `tls` feature
and call `serve_tls`. It runs the same connection code as `serve`, so connect info,
`ServerOptions` and draining are the same.

```rust,no_run
use std::{io, sync::Arc};

use axum::Router;
use baukit_runtime::{ServerOptions, serve_tls};
use rustls::{
    ServerConfig,
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, PrivateKeyDer},
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

# async fn run(
#     router: Router,
#     certificates: Vec<CertificateDer<'static>>,
#     key: PrivateKeyDer<'static>,
#     shutdown: CancellationToken,
# ) -> Result<(), Box<dyn std::error::Error>> {
let mut tls = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(certificates, key)?;
tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];

let listener = TcpListener::bind("127.0.0.1:8443").await?;
serve_tls(listener, router, Arc::new(tls), ServerOptions::default(), shutdown).await?;
# Ok(())
# }
```

Clients choose HTTP/2 only when `alpn_protocols` contains `h2`, and rustls offers nothing by default.
The handshake must finish within the header read timeout. Until then it holds one of the
`max_connections` slots, and other clients are served in the meantime. Shutdown closes a connection
that is still in its handshake. A failed handshake is logged at `trace`.

The `tls` feature enables neither a crypto provider nor TLS 1.2 in rustls. The product's own rustls
dependency chooses both.

## Listener ordering

`ShutdownOrder::Together` stops both listeners at once. `OpsOutlivesApi` keeps operations serving
until the API has drained or the deadline expires.

`OpsOutlivesApi` is the one you usually want. If the ops listener dies first, the orchestrator's
readiness probe starts failing while the API is still finishing in-flight requests, and the events
land in the wrong order: the platform reports the process as unhealthy rather than as shutting down
normally. Keeping ops alive lets the process say "draining" until it is actually done.

Both listeners arrive already bound, so addresses and socket options stay in the composition root. If
either listener fails, shutdown is triggered and the peer is drained.

## Supervised tasks

`TaskSupervisor` ties named background tasks to one shutdown token. `RestartPolicy::FailProcess`
brings the process down as soon as the task stops. `Restart { max_restarts }` restarts up to that many
times, then brings the process down.

There is no infinite-restart option on purpose. A task that keeps dying and keeps restarting is a
service that looks alive to its orchestrator while doing no work, and that is a worse outage than a
crash because nothing escalates. Exhausting the budget triggers shutdown and lets the platform
restart the whole process with the backoff and alerting it already has.

Give each task the `child_token`, not the parent. Triggering a child also triggers the shared process
token, so a task that decides to stop takes the process with it rather than leaving it half-running.

## Build identity

`build_info!` captures version, commit, and Rust version from the crate that invokes it. `GIT_COMMIT`
comes from the build pipeline and falls back to `"unknown"` locally. `ServiceInfo` holds the canonical
`ServiceIdentity` alongside that build metadata, so runtime, logs, metrics, and traces cannot disagree
about which process this is.

## Scope

No product configuration, no telemetry policy, no routes. The crate composes what a process needs and
leaves everything above it alone.

## TLS crypto provider

Baukit uses aws-lc-rs for rustls. Products must keep that provider consistent
across normal and dev dependencies. Use sqlx `tls-rustls-aws-lc-rs`, not
`tls-rustls`. For testcontainers, set
`default-features = false` and add `features = ["aws-lc-rs"]` for Docker fixtures.
reqwest's `rustls` feature already selects aws-lc-rs.

Check the product graph with `cargo tree -e features -i rustls`. If rustls has
both `ring` and `aws_lc_rs` enabled, its client and server config builders can
panic at startup unless the process explicitly installs a provider. A Baukit
workspace test builds a hyper-rustls connector, which reads that default, without installing one.
rustls 0.23.49 deprecates the builders that look for a default.

A product that uses `ring` gets `aws_lc_rs` enabled in the same rustls build through
`baukit-telemetry`, with or without the `tls` feature here. Build its configs with
`ServerConfig::builder_with_provider` and `ClientConfig::builder_with_provider`, which take the
provider as an argument and never look for a default.

## Lifecycle logs

The listener pair logs `listener started` with `listener` and `address` for
each listener, then `listener drain started` and `listener drain finished`
with the outcome when shutdown begins. Spawned tasks keep the span of the code
that spawned them. Call `ServiceInfo::log_startup(&config)` once after
telemetry is up: it logs the service, version, commit and the effective
configuration through its `Debug` output, so keep every secret in a
`baukit_config::Secret`, whose `Debug` redacts it. It also logs one warning that
names the environment variables and secret files that the configuration does not
read.

## Supervised loops

`supervised_loop` runs a loop body on an interval until shutdown and records
`background_loop_last_success_timestamp_seconds{loop}` after each success. At its start it
records `background_loop_started_timestamp_seconds{loop}` and
`background_loop_interval_seconds{loop}`. A
failed iteration logs a `warn` line with the loop name and its error text at
`debug`. An iteration that is running when shutdown begins finishes first.

```rust,no_run
use std::time::Duration;
use baukit_runtime::{LoopSpec, ShutdownToken, supervised_loop};

# async fn sweep() -> Result<(), std::io::Error> { Ok(()) }
# async fn run(shutdown: ShutdownToken) -> Result<(), Box<dyn std::error::Error>> {
let spec = LoopSpec::new("sweep", Duration::from_secs(60))?;
supervised_loop(spec, &shutdown, sweep).await;
# Ok(())
# }
```

The shared service dashboard shows the age of each loop's last success. The shipped alert
`BaukitBackgroundLoopStale` fires when it is older than three intervals plus five minutes, also for a
loop that never succeeded. Give a loop the interval at which it should succeed.

## Limits for database waits

sqlx 0.9.1 waits for an answer without a limit and sets no TCP keepalive. When the network drops a
connection after PostgreSQL got the statement, no error arrives, not even the one of
`statement_timeout`. A background loop then stands still until the process restarts. A request has the
timeout of its route, a loop needs a limit of its own. `baukit_runtime::answer_limit` (feature
`sqlx-postgres`) has it:

```rust,no_run
use baukit_runtime::answer_limit::{ANSWER_LIMIT, answered_on};
use sqlx::PgPool;

async fn delete_drafts(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let expired = sqlx::query("DELETE FROM drafts WHERE expires_at < now()");
    let deleted = answered_on(pool, ANSWER_LIMIT, async |connection| {
        expired.execute(connection).await
    })
    .await?;
    Ok(deleted.rows_affected())
}
```

- `answered_on` runs one statement or one short transaction. It opens the transaction itself, so `work` must not
  send `BEGIN` or `COMMIT`. A pass of many independent statements calls it once for each.
- `in_transaction` runs one transaction of many statements. Put `answered` around each statement in it, and no limit
  around the whole.
- PostgreSQL ends a statement itself 5 seconds before the limit, or a fifth of it for limits under 25 seconds. The
  caller gets the error of the server and nothing is written. A shorter `statement_timeout` of the pool stays, a longer
  one does not count here.
- When the answer is missing, the call returns `sqlx::Error::Io` with `TimedOut`. PostgreSQL may have done the work,
  because the answer to the `COMMIT` can be the one that is lost, and `statement_timeout` does not end a slow `COMMIT`.
  The next run has to be safe to repeat, for example because it deletes by age or updates only rows that still match.
- A call that ends early, by an error or because its caller dropped it, keeps its place in the pool until the server has
  answered. So the server never works on more statements of the pool than the pool has places. When no answer comes, the
  place is free after the limit once more and 5 seconds, for `ANSWER_LIMIT` 40 seconds after the call ended.
- After `Ok` sqlx pings the connection before the pool takes it back, without a limit. When the network goes during that
  ping, the place stays taken until TCP gives up, on Linux after about 15 minutes. The caller has its answer by then.
- `ANSWER_LIMIT` is 35 seconds, 6 more than the default `statement_timeout`. Take a longer limit for a statement that
  reads many rows.

The background work of the baukit crates has these limits:

| Work | Limit | After it |
|---|---|---|
| Claim with its sweeps, renewal, completion, failure, release, cancellation check and queue sampling of `PostgresJobStore` | 35 s per operation | The runner logs a store error and tries again with backoff. A lost claim comes back when its lease expires. |
| Enqueue, requeue and cancellation request of `PostgresJobStore` | 35 s | The caller gets `StoreError::Database`, and the job can exist all the same. Set an idempotency key and repeat the call. |
| `PostgresJobStore::cleanup_terminal_jobs` and its purge | 5 minutes per batch | The purge of that table fails and the next maintenance run repeats it |
| `spawn_enqueue_listener` | 35 s to connect, then a check after each quiet minute with 35 s to answer | Wakes the runner once and reconnects. Polling finds the jobs enqueued until then. |
| Handlers in a worker, such as suite delivery, erasure, data-subject exports and the daily maintenance | The timeout of the job, 10 minutes in the generated worker | The attempt fails and the job is retried |
| `Maintenance::run` | 15 minutes per batch, 35 s for the check that the table exists | The purge of that table fails and the next table follows |
| Purges of `baukit-auth` | 5 minutes | As above |
| Hourly cleanup of the suite links | 5 minutes per statement | The pass rolls back. The next pass runs an hour later |
| `KeyRotation::start` and `KeyRotation::pass` | 35 s per step, 2 minutes per call of `SealedRows` or `KeyChangeLog`, a batch of 100 rows for `reseal` | `start` returns the error, a pass runs again at the next interval |
| `ManagedKeys::refresh` | 5 s | The cached keys stay |
| Erasure reports of the generated platform backend | 35 s per statement | The next run reports what is left |

`baukit_ops::connect_for_migrations` turns `statement_timeout` off on purpose. The deadline of the migration Job ends it.

`KeyRotation` and the purges of `baukit-auth` run on a connection that the limit only drops. The pool of `baukit-ops` frees its place after
`statement_timeout` plus 5 seconds more.

## Panics

`catch_panic` runs a future and returns `Err(Panicked)` when it panics, so a loop outlives one bad
iteration. `join_failure` says "panicked" or "cancelled" for a Tokio `JoinError`, whose own text
holds the text of the panic. `TaskSupervisor` logs that way too.

## Secret reload

`reload_secrets` polls the files behind the `LiveSecret` fields of a configuration every 10 seconds
until shutdown. Take the `SecretReloader` from `ConfigLoader::load_reloadable` in `baukit-config`:

```rust,no_run
use baukit_config::SecretReloader;
use baukit_runtime::{RestartPolicy, ShutdownToken, TaskSupervisor, reload_secrets};

# fn run(reloader: SecretReloader, shutdown: ShutdownToken, mut workers: TaskSupervisor) {
workers.spawn("secret-reload", RestartPolicy::Restart { max_restarts: 3 }, move || {
    let (reloader, shutdown) = (reloader.clone(), shutdown.child_token());
    async move { reload_secrets(reloader, &shutdown).await }
});
# }
```

At startup the loop logs the names of the files it watches, also when there are none. A field that is
missing from that line needs a restart to change.

When the files are broken, the process keeps the old values and readiness does not change. The log has
one `warn` line for each new reason and one line when the files are usable again. The metrics are
`secret_reloads_total{outcome}`, `secret_reload_rejected` and
`secret_reload_last_success_timestamp_seconds`. `BaukitSecretReloadRejected` fires after 15 minutes of
rejection.
