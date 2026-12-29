# Get a service onto dashboards and alerts

At the end of this page a baukit service exposes metrics on its ops listener,
Prometheus scrapes it, the shared dashboard and alert pack show it, every alert
links to a runbook, and `baukit check observability` fails the gate when a
dashboard references a metric that does not exist. The page is for product
developers adding metrics and for whoever installs the observability pack.

The metric names, labels and log fields are fixed in
[the telemetry specification](../platform/telemetry-spec.md). This page shows
how the pieces connect and does not restate that contract.

## Start telemetry and the ops listener

Every process builds a `baukit_telemetry::TelemetryBuilder` from its
`ServiceInfo`, then passes the Prometheus handle to the ops router. From
`examples/minimal-api/src/main.rs`:

```rust,ignore
let service = ServiceInfo::new(PRODUCT, ProcessKind::Api, build_info!(), config.environment);
let mut telemetry_builder = TelemetryBuilder::new(service.telemetry_identity().clone())
    .sampling_ratio(config.telemetry.trace_sampling_ratio)
    .log_format(config.telemetry.log_format);
if let Some(endpoint) = &config.telemetry.otlp_endpoint {
    telemetry_builder = telemetry_builder.otlp_endpoint(endpoint);
}
let telemetry = Arc::new(telemetry_builder.init()?);
```

The ops listener is separate from the API listener. It binds
`ops.bind_address` and `ops.port`, default `0.0.0.0:9090`, and serves
`/healthz`, `/readyz` and `/metrics` through `baukit-ops`. The public API
listener answers `/metrics` with 404. Do not route to the ops port.

Telemetry config keys, read from `<PREFIX>__TELEMETRY__<KEY>`:

| Key | Default | Effect |
|---|---|---|
| `otlp_endpoint` | `OTEL_EXPORTER_OTLP_ENDPOINT` when set, else none | where traces go; none disables export |
| `trace_sampling_ratio` | `1.0` | 0.0 to 1.0 |
| `log_format` | `auto` | `auto` picks JSON when deployed and pretty locally; `json` or `pretty` forces one |
| `resource.service_name`, `resource.service_version`, `resource.service_commit`, `resource.product` | none | override the identity `ServiceInfo` derives |

`OTEL_TRACES_SAMPLER` and `OTEL_TRACES_SAMPLER_ARG` override `trace_sampling_ratio` with one of
`always_on`, `always_off`, `traceidratio`, `parentbased_always_on`, `parentbased_always_off` or
`parentbased_traceidratio`. A ratio sampler without `OTEL_TRACES_SAMPLER_ARG` uses
`trace_sampling_ratio`. A bad value stops the process at startup.

Protocol events from `trace_event!` and `protocol_event!` (target `baukit::protocol`) go to traces as span events and
never to the logs. They stay on under `RUST_LOG=warn`; `baukit::protocol=off` turns them off.
The job queue, browser sessions, sync pulls, erasure sagas, suite links and membership caches emit
them in every build, with roles as nodes and only states and counts as fields.

Some libraries log tool arguments, hosts or addresses at `debug` or `trace`. `RUST_LOG=debug` therefore
keeps `rmcp`, `hyper_util`, `reqwest`, `rustls` and `tonic` at `info`, and `rustls_platform_verifier` is off
at every level because its error line names the host of a failed certificate check. To see one of them, name
it: `RUST_LOG=debug,hyper_util=trace`. Its lines and the events in your traces then contain the hosts of
your users' URLs.

The chart sets `OTEL_EXPORTER_OTLP_ENDPOINT` from `config.otlpEndpoint`, and the two sampler
variables from `config.tracesSampler` and `config.tracesSamplerArg`.

On the baukit platform, set `config.otlpEndpoint` to
`http://otel-collector.observability.svc.cluster.local:4317` and allow egress to the
`otel-collector` pods in `observability` on 4317. Tempo admits OTLP only from the collector. The
collector samples at the tail: it keeps every error trace (a request answered with a 5xx is one), every trace longer than 1s, and every
trace outside `production`. In `production` it keeps 25% of the traces with protocol events and
10% of the rest. Leave the head sampler at its default 1.0 so the collector sees whole traces.

The collector adds the sending pod's `k8s.namespace.name`, `k8s.pod.name` and `k8s.deployment.name`
to every span's resource, and its `baukit.dev/workload` label as `baukit.workload`. It finds the pod
by the connection's source IP, so export straight to the collector, not through another collector or
a proxy. Under a Flagger canary, `baukit.workload` is `<fullname>-api-primary` on the primary and
`<fullname>-api` on the canary, so TraceQL such as `{ resource.baukit.workload = "shop-api" }`
selects the canary's traces and `=~ ".*-primary"` the primary's.

`baukit-http` records `http_requests_total`, `http_request_duration_seconds`,
`http_requests_in_flight`, and `webhook_requests_total` (via `count_webhooks`).
`baukit-ops` adds the pool gauges when the database feature is on, and the
worker runtime adds the `worker_*` metrics. The observability pack ships 90-day
edge recording rules (`baukit-edges.rules.yml` and `service-map.last-seen.rules.yml`),
`BaukitEgressDestinationUndeclared` (inert until a generated `destinations_rule`
file is mounted), the five `BaukitAuditArchive*` alerts, and webhook and audit
archive panels in the service overview dashboard. The OpenTelemetry collector
counts calls between workloads before tail sampling as
`traces_service_graph_request_total` on port 8889. You do not record these
yourself.

## What gets a span

Every inbound request, outbound call, job run and adapter call opens a span, so a trace shows where
a request spent its time and where it failed.

| Work | Span | Opened by |
|---|---|---|
| Inbound request | `http.request` with `http.route`, kind `server` | `baukit-http` |
| Outbound HTTP call, gRPC call or TCP tunnel | `egress.request`, kind `client` | `baukit-egress` `GuardedClient`, `GuardedGrpcChannel`, `GuardedConnector` |
| Job attempt | `job {kind}` | the `baukit-jobs` runner |
| Port method of an adapter, database calls included | named after the method | `#[tracing::instrument]` on the method |
| Public service method | named after the method | `#[tracing::instrument]` on the method |
| Background loop iteration | `loop iteration`, in a new trace each time | `baukit_runtime::supervised_loop` |

Every other span has kind `internal`, job attempts included.

`egress.request` carries `server.address`. It is the host only when the client's options list it, and
`user-chosen` otherwise, so a trace never shows the host of a user's webhook. See
[outbound HTTP](outbound-and-limits.md).

`baukit check patterns` keeps the work on those paths. `rust-raw-server` flags `axum::serve`
outside `baukit-http` and `baukit-runtime`; serve a listener with `baukit_runtime::serve_listener`,
or with `serve_tls` when the process terminates TLS itself.
`rust-raw-db` flags `sqlx` queries and pool construction outside a Postgres adapter, store module or
`sqlite.rs` module,
`rust-raw-redis` the `redis` crate outside the rate limiter's store, and `rust-raw-net-client` and
`rust-raw-http-client` raw network and `reqwest` clients outside `baukit-egress`. `ob-adapter-span`,
`ob-service-span`, `ob-spawn-span` and `ob-loop-heartbeat` check the spans themselves.

The generated backend proves its coverage in `tests/conformance.rs`.
`every_documented_route_is_traced` calls `baukit_test::assert_routes_traced`, which sends one
request per OpenAPI operation and names each operation that opened no `http.request` span. With a
worker, `every_job_kind_is_traced` calls `baukit_test::assert_jobs_traced` for every job kind.
The database and Redis calls inside baukit's own store modules open no span per call; the span of
the job, request or adapter method around them covers them.

## Raise the log level for a while

Production runs at `info`, so the `debug` fields from the plan's level table stay in the process.
To see them for one target, set `ops.admin_token` (`<PREFIX>__OPS__ADMIN_TOKEN`) and call the ops
port:

```sh
curl -X PUT http://localhost:9090/ops/log-level \
  -H "Authorization: Bearer $OPS_ADMIN_TOKEN" -H 'content-type: application/json' \
  -d '{"filter":"orders_services=debug","ttlSeconds":600}'
```

`filter` takes `tracing` directives, at most 256 bytes, and they sit on top of the configured
filter. `ttlSeconds` defaults to 300 and caps at 3600. The configured filter comes back when the
TTL ends, and the next `PUT` replaces the previous override and its timer. Directives that name
`rmcp` get 400, because its `trace` output carries tool arguments. The route answers 401 without
the token, 413 for a body over 1 KiB, and 429 after 10 calls a minute from one IP. Every change
leaves one INFO line `log level raised` with `principal`, `filter` and `ttl_seconds`. Without
`ops.admin_token` the route does not exist. Hand-written binaries mount it with
`baukit_ops::log_level::log_level_router(telemetry.log_level().clone(), token)` behind a rate
limiter, with the `log-level` feature of `baukit-ops` on. The token is a `LiveSecret`, so a reloaded
file replaces it on the next request.

A product with sign-in also serves `POST /admin/keys/rotate` on the same port and with the same token. It
asks for a new data key before the old one is 90 days old:

```sh
curl -X POST http://localhost:9090/admin/keys/rotate \
  -H "Authorization: Bearer $OPS_ADMIN_TOKEN" -H 'content-type: application/json' \
  -d '{"ring":"browser_sessions"}'
```

It answers 202 with `{"rotation":"accepted"}`. While a rotation runs it changes nothing and answers 200
with `{"rotation":"already_running"}`. An unknown ring is 404. The ring `erasure_hashes`, whose keys hash
erased subjects, rotates only through this route. Hand-written binaries mount it with
`baukit_ops::keys_admin::audited_rotate_keys_router(rings, token, audit)` behind a rate limiter, with the
`data-keys` feature of `baukit-ops` on.

Each call with the right token records one `config_changed` event with key `rotate_keys:<ring>` and actor
`ops-admin-token` before it reaches the ring. If that record fails, the route answers 503 with code
`audit_unavailable` and requests nothing. The event records the attempt, so a ring that does not exist or
already rotates has one too. The rotation itself writes `admin_action` events such as `data_key_activated`,
with the system as actor. A rotation without a `config_changed` event before it came from the schedule.
Operators share the admin token, so the event does not say which person called.

`audited_log_level_router(control, token, audit)` takes any `baukit_audit::AuditEvents` and
records one `config_changed` event with key `log_level` and actor `ops-admin-token` before it
changes the filter. If that record fails, the filter stays as it was and the route answers 503
with code `audit_unavailable`. Templates with sign-in pass the product's `PostgresAuditEvents`
for both the API and the worker. The event holds the key only: a `tracing` filter is free text,
and audit codes do not accept it, so the `log level raised` line is where the filter shows up.

## One ERROR line per failed request

A failed request writes one ERROR line. When a handler returns `ApiError::internal(cause)`, the
response logs `request failed with an internal error` at ERROR in the request span, with the cause
and its whole `source()` chain in the `error` field, for example
`error=loading the item failed: connection refused`. A database error appears as its SQLSTATE, table and
constraint, for example `SQLSTATE 23505, table people, constraint one_per_email`, because PostgreSQL puts
values of the row into its messages.

`ApiError::unavailable(delay).with_cause(error)` writes the same kind of line for a `503`, `request answered as
unavailable`, with the source location of the caller. A `503` without a cause writes it at WARN.

Every span below the boundary records its error at WARN. Adapters, services and handlers carry
`#[tracing::instrument(skip_all, err(level = "warn"))]`, so the trace still shows which span
failed and why. Bare `err` would add an ERROR event per layer, and an alert on ERROR lines would
count one failure three times. `baukit check` (the `ob-adapter-span` and `ob-service-span` rules)
rejects bare `err` and `err(level = "error")` on adapter and service methods.

### Test that a log keeps personal data out

Plant a plain name such as `Quillon Abernathy` in the request, and fail the test when the name is in the log. Don't
plant an e-mail address. `baukit-telemetry` replaces every address in a log line or span with `[REDACTED]`, so the
test would pass although the code logs the field.

### Expected refusals

An answer such as "no free slot" or "not entitled" is a normal result of a product rule, and at WARN
it hides the faults next to it. Implement `ExpectedRefusal` for the error type, leave `err` out of the
attribute and make one `log_failure` call the whole body of the method:

```rust,ignore
use baukit_core::refusal::ExpectedRefusal;
use baukit_trace::log_failure;

impl ExpectedRefusal for BookingError {
    fn is_expected_refusal(&self) -> bool {
        match self {
            Self::NoFreeSlot | Self::NotEntitled => true,
            Self::Store(_) => false,
        }
    }
}

#[tracing::instrument(skip_all)]
pub async fn book(&self, request: BookingRequest) -> Result<Booking, BookingError> {
    log_failure(async {
        let slot = self.slots.free(request.day).await?;
        self.reserve(slot.ok_or(BookingError::NoFreeSlot)?).await
    })
    .await
}
```

A refusal logs `request refused` at INFO with the text in the `refusal` field, and the exported span
keeps its status unset. Every other error logs at WARN and fails the span, as `err(level = "warn")`
does. Match every variant without a wildcard, so a new one does not compile until you classify it.
Both events have the target `baukit_trace::failure`.

Each instrumented method that passes the refusal on needs this form, otherwise its own
`err(level = "warn")` logs the WARN. The two rules accept it, and still reject `err(level = "info")`,
which would also hide a lost database. They also reject a `?`, a `return` or a statement around the
`log_failure` call, because an error that leaves there is never logged.

Work with no HTTP boundary above it, such as a job handler, decides for itself what counts as an
ERROR and logs it with `tracing::error!`.

## Jump from a metric or a log line to its trace

`TelemetryBuilder::init` keeps the latest sampled `trace_id` per bucket of every
histogram that has buckets. Pass `telemetry.exemplars().clone()` to `OpsRouter::with_exemplars`, and a scrape
with `Accept: application/openmetrics-text` gets lines such as
`http_request_duration_seconds_bucket{...,le="0.25"} 4 # {trace_id="4bf9..."} 0.2 1764600000.123`.
Prometheus 3 asks for OpenMetrics first, so every scrape of a template service goes through this
conversion. Prometheus stores the exemplars only with `--enable-feature=exemplar-storage`, and
Grafana shows them on a panel once the Prometheus datasource has an exemplar link to the trace
datasource. The local platform sets both. The service overview dashboard turns exemplars on for its p95
panels of these histograms, so a dot on the panel opens the trace in Tempo. `check-dashboards.py`
fails a panel that charts a quantile of one of them without `"exemplar": true` on a target. `baukit check observability` applies the same rule to a product's dashboards, and the generated API dashboard passes it. The worker's operations listener serves the same
exemplars for `worker_job_duration_seconds` and mounts the same log-level route.

For logs, both packs can provision a Loki datasource whose `trace_id` field links to the trace
datasource: set `traceLinks.enabled=true` and `traceLinks.loki.url`, and change
`traceLinks.tracesDatasourceUid` when the trace datasource is not `tempo`. Leave it off on the
local platform, whose Grafana already defines that Loki datasource with the same link.

## Add a product metric

Product metrics use the `metrics` crate macros `counter!`, `gauge!` and
`histogram!` with a literal name. The name starts with the product prefix,
counters end in `_total`, and gauges and histograms do not. Labels follow the
label rules in section 2.5 of the telemetry spec: no paths, user ids, emails,
tokens, error text or request ids, and every label's value set is known at build
time.

A histogram needs its buckets when telemetry starts, in every process that records it:

```rust
TelemetryBuilder::new(identity)
    .histogram_buckets("shop_checkout_duration_seconds", &[0.1, 0.5, 1.0, 2.5, 10.0])
```

Without them Prometheus gets a summary with `quantile` labels, and `shop_checkout_duration_seconds_bucket`
does not exist. Make every alert threshold one of the bounds. `init` fails for empty or unordered
bounds and for a metric that already has buckets, which includes Baukit's own histograms.

The generated `baukit-check.toml` already tells the check where to look:

```toml
[observability]
dashboards = ["deploy/observability/dashboards"]
rules = ["deploy/observability/rules"]
sources = ["backend/crates"]
metric-prefix = "<app_crate>_"
```

That block comes from `templates/common/baukit-check.toml`, rendered with the
product's crate name. With it, `baukit check observability` finds the name in every
`counter!`, `gauge!` and `histogram!` call under `backend/crates`. It fails when no
dashboard panel and no alert uses a product metric, when the name breaks the suffix
rules or lacks the prefix, and when the name is neither a string literal nor a
string constant. It also fails when a query reads `_bucket` of a histogram that no
`.histogram_buckets(..)` call under `backend/crates` names.

## Chart it and alert on it

A generated backend ships its own pack:

- `deploy/observability/dashboards/api.json`, rendered from
  `templates/backend/deploy/observability/dashboards/api.json.jinja`
- `deploy/observability/rules/api.rules.yml`, with the `ApiHighErrorRatio` alert
- `docs/runbooks/api-high-error-ratio.md`, which that alert's `runbook_url`
  points to

Add a panel or an alert for each new metric. A recording rule alone is not enough, a
panel or an alert must query its result. Name datasources through
a variable declared in `templating` or `__inputs`, or list a fixed uid in
`datasource-uids`. Write rule expressions against the raw `status` code with
`status=~"5.."`. Status classes such as `"5xx"` are not stored labels, and the
check rejects them. So does the plural `http_requests_duration_seconds`,
`service_name` in a Loki selector, and `job` instead of `job_kind` on worker
metrics.

The checks read these files. Nothing loads them into a cluster's Prometheus
yet. The baukit platform accepts `PrometheusRule` objects only in its own namespaces, so the platform operator
adds the product's rules and dashboards to the platform repository.

Every alert gets a `runbook_url` and a runbook file. The runbook says what the
alert means and what to check first.
Set `runbooks = "docs/runbooks"` under `[observability]` (and on a pack) and
`baukit check runbooks` checks that every alert's runbook exists, has the five
sections and has at least one `triage` block that `baukit observe triage` can run.
List Loki rule directories under `runbook-rules`, so their alerts need runbooks
without being read as PromQL.

## Run the checks

```sh
baukit check observability
```

The rule reads `[observability]` from `baukit-check.toml`. Without the table it
fails when the repository emits metrics, and otherwise prints a note and passes. A metric counts as existing when it is in baukit's
catalog, in a recording rule, in a `metrics` allowlist file, or emitted under
`sources`. For dashboards over third-party metrics, add an
`[[observability.packs]]` entry with its own `metrics` lists and
`catalog = false`. Names allowed in one pack never leak into another. The full
rule list is in [`lint/README.md`](../../lint/README.md).

The generated CI workflow runs `baukit check` with the `observability` rule in
the same job as the other rules. It also has an `observability-lint` job that
runs `deploy/observability/lint/check-metric-names.py` from the matching baukit
tag, but only when `deploy/observability/product-metrics.txt` exists. That file
lists product metric names one per line, with an optional `histogram` marker for
histograms with registered buckets. See the rendered `docs/observability-lint.md` in your product for its format.
`promtool check rules` and `promtool test rules` run in the product gate and
need Docker.

Inside baukit itself, after touching metric names or anything under
`deploy/observability`:

```sh
python3 deploy/observability/lint/check-metric-names.py
```

A new baukit metric goes into the telemetry spec first, then into the
`SPEC_METRICS` list in that script.

## Install the shared pack

`deploy/observability` is a Helm chart with baukit's service dashboard,
recording rules and alerts. From `deploy/observability/README.md`:

```sh
helm upgrade --install baukit-observability deploy/observability \
  --namespace observability --create-namespace \
  --set runbookBaseUrl=https://github.com/PatrickKoss/baukit/blob/main/docs/runbooks/app
```

`runbookBaseUrl` is required. The chart replaces the `RUNBOOK_BASE_URL` token in
every alert, so a render without it fails. Point it at `docs/runbooks/app/` in
the baukit release you deploy. Each alert slug has a file there, for example
[`rate-limit-store-errors.md`](../runbooks/app/rate-limit-store-errors.md).

The pack emits a dashboard ConfigMap labelled `grafana_dashboard: "1"`, rule
ConfigMaps, and a `PrometheusRule` when the cluster serves
`monitoring.coreos.com/v1`. The Prometheus `ruleSelector` must admit
`app.kubernetes.io/part-of: baukit-observability`.

The shipped alerts cover error budget burn, p95 and p99 latency, scrape and
target absence, missing `build_info`, database pool saturation and acquire
timeouts, rate-limit store errors, MCP errors, failed privacy operations, worker
failure, retry, queue age and failed jobs, egress error ratio, latency and
open circuits, rejected secret reloads, credentials close to expiry, data keys that are
too old, stuck or do not open, a root key older than a year, an identity provider that refuses the
service or does not answer, background loops that stopped succeeding, and failed runtime assertions (`always!` and `unreachable!` from
`baukit-trace`). The
thresholds and the 99.9% SLO they assume are described in the pack README.
Change them there, then run `promtool check rules`.

A product with its own objectives sets `slo:` in its baukit-app release instead of editing the pack.
The chart then renders a PrometheusRule with availability and latency objectives, optional per route
class, and burn-rate alerts that link the `slo-burn` runbook. The chart README lists the values.

## Platform alerts that concern a product

`deploy/observability-platform` alerts the platform operator. Some of its alerts name a product's workload:

- `BaukitContainerOomKilled` fires when the kernel stops a container at its memory limit, and
  `BaukitContainerMemoryNearLimit` when a container stays above 90 percent of it for 15 minutes. Label the pod
  template with `baukit.dev/memory-alerts: "off"` when a build or browser workload fills its limit on purpose.
- `BaukitCnpgBackupMissing` and `BaukitCnpgBackupStale` fire for a PostgreSQL cluster without a recent backup. See
  [Backups of stored data](cli.md#backups-of-stored-data) for the annotation that silences them.
- `BaukitCnpgWalRateHigh` fires when an instance writes more than 512 MiB of WAL per hour over 6 hours.

`BaukitAlertmanagerNotDelivering` and `BaukitFluxWorkersBusy` concern the platform itself.
The [chart README](../../deploy/observability-platform/README.md) describes the heartbeat receiver, and the
[platform README](../../deploy/platform/README.md#flux-workers) the Flux workers.

## Scrape the service

In the `baukit-app` chart, set `serviceMonitor.enabled: true`. The chart then
creates a ServiceMonitor for the ops port with `serviceMonitor.interval`, default
`30s`, and `serviceMonitor.scrapeTimeout`, default `10s`. Add
`serviceMonitor.labels` when your Prometheus selects monitors by label. The
chart NetworkPolicy already admits the pods matched by
`networkPolicy.prometheus` to the ops ports.

Target discovery attaches the `product`, `service`, `environment` and
`namespace` labels. They are platform labels, not metric labels your code sets.

## Verify a running product

`deploy/observability/verify/verify-observability.sh` checks a product you
already started. It takes the environment prefix as its only argument and reads
`<PREFIX>_VERIFY_*` settings. It asserts that public `/metrics` is 404, scrapes
every ops listener, searches the logs for forbidden values such as test secrets,
and resolves every dashboard and alert metric against the live scrapes.
`<PREFIX>_VERIFY_LOG_FILES` and `<PREFIX>_VERIFY_FORBIDDEN_VALUES_FILE` are
required. The pack README has the full invocation.

## Reference

- [Telemetry specification](../platform/telemetry-spec.md)
- [`deploy/observability/README.md`](../../deploy/observability/README.md)
- [`lint/README.md`](../../lint/README.md), the `observability` rule
- [`templates/common/docs/observability-lint.md`](../../templates/common/docs/observability-lint.md)
- [`templates/common/baukit-check.toml`](../../templates/common/baukit-check.toml)
- [`rust/crates/baukit-telemetry/README.md`](../../rust/crates/baukit-telemetry/README.md)
- [`rust/crates/baukit-ops/README.md`](../../rust/crates/baukit-ops/README.md)
- [`deploy/chart/baukit-app/README.md`](../../deploy/chart/baukit-app/README.md)
- [`examples/minimal-api/src/main.rs`](../../examples/minimal-api/src/main.rs)
- [App runbooks](../runbooks/app/)
- [ADR 0029: observability contract](../adr/0029-observability-contract.md)
- [ADR 0011: separate API and ops listeners](../adr/0011-separate-api-and-ops-listeners.md)
- [Control outbound HTTP and request rates](outbound-and-limits.md)
- [Deploying](deploying.md)

## Client error reports

Generated web and mobile apps send unhandled errors to `POST /telemetry/v1/logs` on their own API.
`@baukit/telemetry-web` catches `error`, `unhandledrejection` and render errors in the root boundary.
`@baukit/telemetry-native` hooks React Native's `ErrorUtils` and, in release builds, the rejection tracker
of Hermes. In the web build of an Expo app it listens to the window. Both send one OTLP/JSON log record per
error with the W3C trace id the failed request carried, and store nothing on the device.

By default a report carries only `exception.type`, `component.name`, `http.route`, `app.version`,
`app.build` and `request_id`. Messages, stacks and navigation steps come from `buildDebugAttributes`
and are sent only during a support session the user starts with `startDebugSession`. The relay in
`baukit-http` (`client_telemetry_router`) drops them unless `accept_debug` is set.

The relay drops every other attribute, checks the trace id, rejects bodies over 16 KiB with 413 and
keeps at most 20 records per request. It writes one `tracing` error event per record, so reports
reach the same log pipeline and can be searched by `trace_id`. The template mounts it in the per-IP
rate limit bucket without authentication, because errors happen before sign-in too.

The app stores ask about these reports. [Declare error reports](compliance.md#declare-error-reports)
shows the entry in `data-inventory.toml`.
