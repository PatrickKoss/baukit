# ADR 0029: Every baukit backend emits the same resource attributes and fixed metric names, and shipped dashboards may query only those names

## Status

Amended 2026-12-29.

## Context

Products built before baukit each named their HTTP metrics differently: plural
and singular duration names, status classes against raw codes, raw paths
against route templates, `service_name` against `service` in Loki. A shared
dashboard or alert then works for one product and shows nothing for the next.

Baukit ships dashboards, alerts and recording rules under
`deploy/observability/` and `deploy/observability-platform/`. Those only work
if every backend emits the names they query, and if a dashboard edit cannot
reference a name no backend emits.

## Decision

The [telemetry specification](../platform/telemetry-spec.md) is the contract.
It fixes the resource attributes, the metric names, types and labels, the label
rules, the log fields and Loki labels, and trace propagation. This ADR does not
restate them.

- `baukit-telemetry` sets the resource attributes from `ServiceIdentity`. The
  process part of `service.name` comes from `ProcessKind` and the environment
  from `DeploymentEnvironment`, both enums in `baukit-core`, so a value outside
  the spec does not compile. The collector adds Kubernetes attributes. Apps do
  not.
- The crate named in each spec section owns its metrics and records them once:
  `baukit-http` for HTTP server metrics, `baukit-ops` for the database pool,
  `baukit-jobs` for workers, `baukit-mcp` for `/mcp`. Products do not emit
  these names themselves.
- Prometheus exposition is on the operations listener at `/metrics`.
- Product metrics carry the product name as a prefix and follow the same label
  rules. A product lists them in its own allowlist for the lint.
- Every inbound request, outbound call, job run and database call opens a
  span. `baukit-http` opens `http.request` with `http.route` for each request,
  `baukit-egress` opens `egress.request` for each outbound HTTP call, and the
  job runner opens `job {kind}` for each attempt. Product adapters open one
  span per port method, which covers their database calls. Raw servers, SQL,
  Redis and network clients stay inside the modules that own them.
- `baukit-telemetry` samples at the head. `OTEL_TRACES_SAMPLER` takes
  `always_on`, `always_off`, `traceidratio` or a `parentbased_` form, and
  `OTEL_TRACES_SAMPLER_ARG` the ratio. Unset, the sampler is parent based
  with `trace_sampling_ratio` as the root ratio, default `1.0`. An unknown
  sampler or a ratio outside 0 to 1 fails `init`. The chart sets both
  variables from `config.tracesSampler` and `config.tracesSamplerArg`.
- The platform's OTel Collector samples at the tail, after head sampling.
  Services export to it, never to Tempo. It keeps every trace with an error
  span (`baukit-http` marks a request span with a 5xx response as an error), every trace longer than 1s, and every trace whose
  `deployment.environment.name` is `local`, `testing` or `staging`. In
  `production` it keeps 25% of the traces that hold a `baukit.protocol` span
  event and 10% of the others, both by trace id hash, so the two sets nest.
  Head sampling stays at 1.0 by default so the collector sees whole traces.
- The collector counts the calls between workloads before it samples, with the
  `service_graph` connector, as `traces_service_graph_request_total`. The
  connector is alpha, so its names can change in any collector release. It is
  accepted because the image is pinned by version and digest and only the
  observed arrows of the platform map read the metric. It has its own
  configuration file, and removing one `--config` argument switches it off. The
  Kubernetes API proves `client`, and `server` too when the callee sent its own
  span. A `server` with the connection type `virtual_node` is what the calling
  pod reported. An honest pod with `baukit-egress` reports only hosts the
  operator listed, but any pod can invent one, and only the limits bound that.
  The labels, the limits and the switch are in the
  [stack's README](../../deploy/platform/observability-stack/README.md#service-graph).
- Protocol events are span events named `baukit.protocol` with target
  `baukit::protocol`. Their attributes are `protocol.model`, `protocol.node`,
  `protocol.event` and one `protocol.<key>` per field the emit site names.
  Fields hold states and counts, never ids or secrets. The events reach the
  trace exporter and never the logs, and `baukit::protocol=off` turns them
  off.
- A change to the spec is a breaking change for `baukit-telemetry` and
  `baukit-http` and needs a migration note.

## Enforced by

- The `metric-names` gate step runs
  `deploy/observability/lint/check-metric-names.py` on `deploy/observability`
  and on `deploy/observability-platform` with its `metrics.txt` allowlist. It
  fails on a metric not in `SPEC_METRICS` or the allowlist, the plural
  `http_requests_duration_seconds`, a status-class label value such as `"5xx"`,
  `service_name` in a Loki selector, and `job` instead of `job_kind` in a worker
  aggregation. `SPEC_METRICS` is a copy of the spec's section 2 names. Nothing
  checks that the copy matches the spec.
- The `observability-tests` step runs
  `deploy/observability/lint/test_check_metric_names.py`, which tests those
  rejections.
- `baukit_test::assert_metrics_conformance` checks a process's exposition for
  the required names and exact label sets and rejects forbidden names and
  unbounded label shapes. The generated backend calls it in
  `templates/backend/backend/tests/conformance.rs`,
  `health_and_metrics_conform_to_baukit`, which the fixture steps run.
- `rust/crates/baukit-telemetry/src/lib.rs`,
  `resource_contains_exact_contract_attributes`, checks the attribute keys and
  values.

- Trace coverage. `baukit check patterns` runs the ast-grep rules
  `rust-raw-server` (no `axum::serve` outside `baukit-http` and
  `baukit-runtime`), `rust-raw-db` (no `sqlx` query or pool outside a
  Postgres adapter or store module), `rust-raw-redis` (no `redis` outside the
  ratelimit store), `rust-raw-net-client` and `rust-raw-http-client` (no raw
  network or `reqwest` client outside `baukit-egress`), `ob-adapter-span` and
  `ob-service-span` (a span on every adapter and service method),
  `ob-spawn-span` (spawned futures keep the caller's span) and
  `ob-loop-heartbeat` (no hand-rolled background loop).
  `baukit_test::assert_routes_traced` sends one request per OpenAPI operation
  and needs an `http.request` span with `http.route`, and
  `baukit_test::assert_jobs_traced` runs each job kind and needs its `job`
  span. The generated backend calls them in `tests/conformance.rs`,
  `every_documented_route_is_traced` and, with a worker,
  `every_job_kind_is_traced`. `assert_credential_probe_conformance` needs an
  `egress.request` span in every case. `baukit check model-traces` fails on
  a `trace_event!` or `protocol_event!` event no trace spec matches, and on a
  spec event no code emits. The database and Redis calls inside baukit's own
  store modules, and the Redis calls of the rate limiter, open no span per
  call. Nothing checks those.
- Sampling and protocol events. The unit tests in
  `rust/crates/baukit-telemetry/src/sampler.rs` cover each sampler value and
  the refused names and ratios. `baukit-trace`'s
  `each_call_adds_one_span_event_with_the_allowlisted_attributes_only` and
  `an_unsampled_span_exports_no_event`, and `baukit-telemetry`'s
  `protocol_events_reach_the_span_and_not_the_logs`, check the event
  attributes, the sampler and the log filter.
- Tail sampling. `deploy/platform/observability-stack/otel-collector.yaml`
  holds the policies. NetworkPolicy `allow-tempo` admits OTLP only from the
  collector, and the netpol suite of `make platform-e2e` checks that a tenant
  reaches the collector and not Tempo. The node-drain suite fails unless a
  forced-error request's trace reaches Tempo through the collector with its
  `baukit.protocol` event (`deploy/platform/e2e/otlp_trace.py`). Nothing
  checks the production rates.
- Service graph. `deploy/platform/lint/check_service_graph.py` fails in
  `platform-validate` when the collector's version differs from the one the
  connector was read against, and `check_collector_replicas.py` when a second
  replica could split a trace. `deploy/platform/e2e/service_graph.py` runs the
  pinned image and fails unless a trace that sampling dropped still gives its
  arrow. No gate step calls that script.

## Consequences

One dashboard, alert and recording rule set covers every product. Products
give up naming their own HTTP, pool and worker metrics, and products that
predate the spec had to rename metrics and Loki labels. The label rules ban
user identifiers and raw paths, so per-user questions go to logs or traces.

## History

- 2026-08-08, `9e525371`: the telemetry specification was written with the
  first platform specifications. It resolved the naming differences between
  the first products.
- 2026-08-09, `a5dd1acb`: `testing` became an accepted
  `deployment.environment.name`.
- 2026-12-11: the sampling contract, the protocol event attributes and the
  trace coverage rules were added. Before, the sampler was a fixed parent
  based ratio and nothing checked that a route, job or outbound call opened a
  span.
- 2026-12-11: the platform's OTel Collector added tail sampling. Before,
  services exported straight to Tempo and only head sampling applied.
- 2026-12-29: the collector counts calls between workloads before sampling.
  Before, a call that sampling dropped left no record of who called whom.
