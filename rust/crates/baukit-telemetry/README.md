# baukit-telemetry

`baukit-telemetry` installs a service's structured logging, W3C trace propagation, OpenTelemetry
tracer, and Prometheus recorder in one call. `TelemetryBuilder::init` returns a `Telemetry` that
hands out the Prometheus render handle and owns tracer shutdown.

```rust,no_run
use baukit_telemetry::{DeploymentEnvironment, ProcessKind, ServiceIdentity, TelemetryBuilder};

let identity = ServiceIdentity::new(
    "orders",
    ProcessKind::Api,
    env!("CARGO_PKG_VERSION"),
    option_env!("GIT_COMMIT").unwrap_or("unknown"),
    DeploymentEnvironment::Local,
);
let telemetry = TelemetryBuilder::new(identity).init()?;

tracing::info!(message = "service started");
metrics::counter!("domain_operations_total", "operation" => "sync").increment(1);

let exposition = telemetry.prometheus_handle().render();
telemetry.shutdown()?;
# Ok::<(), baukit_telemetry::TelemetryError>(())
```

## Exports

| Item | What it is |
|---|---|
| `TelemetryBuilder` | `new(identity)`, then optional `filter`, `log_format`, `otlp_endpoint`, `sampling_ratio`, `sdk_disabled` and `histogram_buckets`, then `init()`. |
| `Telemetry` | `prometheus_handle()` for the `/metrics` text, `is_otel_sdk_disabled()` and `shutdown()`. |
| `TelemetryError` | Why `init` or `shutdown` failed, such as `AlreadyInitialized` or `MissingOtlpEndpoint`. |
| `record_credential_lifetime` | Reports from when until when a loaded certificate or token is valid. `BaukitCredentialExpiring` fires when less than 25% of that is left, or less than 5% of a lifetime under a day. |
| `PANICS_TOTAL` | Name of the counter the panic hook raises, labeled `file` and `line`. |
| `HTTP_DURATION_BUCKETS`, `DB_POOL_ACQUIRE_DURATION_BUCKETS`, `WORKER_DURATION_BUCKETS` | Histogram buckets, see below. |
| `ServiceIdentity`, `ProcessKind`, `DeploymentEnvironment`, `LogFormat` | Re-exported from `baukit-core`. |
| `tracing`, `metrics`, `opentelemetry`, `OpenTelemetrySpanExt`, `PrometheusHandle` | Re-exported upstream crates and types. |

`filter` overrides `RUST_LOG`, and `otlp_endpoint` overrides
`OTEL_EXPORTER_OTLP_ENDPOINT`. `sampling_ratio` defaults to `1.0` and is clamped
to `0.0..=1.0`. `OTEL_TRACES_SAMPLER` (`always_on`, `always_off`, `traceidratio`,
`parentbased_always_on`, `parentbased_always_off`, `parentbased_traceidratio`) wins over it, and a
ratio sampler reads its ratio from `OTEL_TRACES_SAMPLER_ARG`, else from `sampling_ratio`. Any other
sampler name, or a ratio outside `0` to `1`, fails `init` with `TelemetryError::Sampler`.

`baukit-trace` protocol events (target `baukit::protocol`) become span events and never log lines:
the log layer drops them. The filter gets `baukit::protocol=info` appended, so a `RUST_LOG=warn`
keeps them. A directive that names `baukit::protocol` itself, such as `baukit::protocol=off`, wins. A deployed process without an OTLP endpoint fails `init` with
`MissingOtlpEndpoint` unless the SDK is disabled. With an endpoint set, call
`init` inside the Tokio runtime.

`tracing`, `metrics`, and `opentelemetry` are re-exported, so products emit ordinary spans and
metrics with no Baukit wrapper in between. There is nothing to learn beyond the upstream crates.

## Library log caps

Some libraries write tool arguments, hosts or addresses to their logs. The filter appends a cap for
each of them when `RUST_LOG`, `filter` or a raised log level would let more through:

| Target | Cap | What it logs below the cap |
|---|---|---|
| `rmcp` | `info` | tool arguments |
| `hyper_util` | `info` | the address of each connection, the host of each pooled one |
| `reqwest` | `info` | the host of each new connection |
| `rustls` | `info` | the server name of each handshake |
| `tonic` | `info` | connection errors, which can name the host |
| `rustls_platform_verifier` | `off` | at `error`, the host whose certificate does not match |

A directive that names the target itself wins, so `RUST_LOG=debug,hyper_util=trace` shows everything
from `hyper_util`. A directive for a module, such as `hyper_util::client=debug`, applies to that module.
A failed certificate check still reaches the caller as an error.

`testing::TraceCapture::install_with_rust_log("debug")`, behind the `test-support` feature, captures
spans and logs behind the same filter, so a test can prove what `RUST_LOG=debug` shows.

## Panics

`init` installs a panic hook. Each panic, also one that a server or a worker catches, writes one
error line with the target `baukit::panic`, the message `panicked` and the fields `code.filepath`
and `code.lineno`, and raises `panics_total{file,line}`. `BaukitPanic` fires on that counter.
Neither has the text of the panic, because it can hold user data. A log filter that drops the line
sends it to standard error instead.

A hook that the process installed before `init` runs after this one. The hook of the standard
library prints the text of the panic, so it runs only with `DeploymentEnvironment::Local`. With
`RUST_BACKTRACE` set, a deployed process prints no backtrace for the same reason.

## Initialization is process-global and one-way

A successful `init` cannot be undone. `Telemetry::shutdown` flushes exporters but does not make a
second initialization possible, because the underlying subscriber and recorder registrations are
process-wide.

This has a direct consequence for tests. Every assertion that needs a real recorder, subscriber, or
exporter has to live in a single test in that binary, which initializes telemetry exactly once. Tests
that only need to see log output should install a lightweight subscriber instead, which is what
`baukit_test::init_test_tracing` is for. Discovering this rule from a flaky second test is
unpleasant, so it is stated here rather than only in the rustdoc.

## Label cardinality

Metric label values must be bounded and known at build time. Never label a metric with a path,
identity, token, arbitrary error string, trace ID, request ID, or anything from a provider payload.

Prometheus creates one time series per distinct label combination. A `user_id` label on a metric in a
service with a hundred thousand users is a hundred thousand series, and the failure shows up as an
out-of-memory Prometheus rather than as an obviously bad line of code. Request-scoped values belong on
spans and log lines, where high cardinality is exactly what you want.

## Redaction

The JSON log output and the OTLP span export share one redaction pass. A field
whose name contains `token`, `password`, `secret`, `cookie`, `authorization`,
`email` or a similar marker, or has the word `key` or `session`, is replaced
with `[REDACTED]`. String values are scrubbed for email addresses, bearer
tokens, `code=` query parameters and assignments such as `password=...`. A
field named `code` is kept, because baukit logs stable error codes there.

## Histogram buckets

The crate owns the recorder, so it owns bucket configuration. `HTTP_DURATION_BUCKETS`,
`DB_POOL_ACQUIRE_DURATION_BUCKETS`, and `WORKER_DURATION_BUCKETS` are exported for the crates that
record those metrics. `baukit-http` and `baukit-ops` record through the `metrics` facade and never
install a recorder of their own, which is what lets one process have one recorder with consistent
buckets. The `mcp_*_duration_seconds` histograms use `HTTP_DURATION_BUCKETS`.

A product registers its own histograms with `histogram_buckets`, once per metric and in every process
that records it:

```rust
use baukit_telemetry::{ServiceIdentity, TelemetryBuilder};

fn builder(identity: ServiceIdentity) -> TelemetryBuilder {
    TelemetryBuilder::new(identity)
        .histogram_buckets("shop_checkout_duration_seconds", &[0.1, 0.5, 1.0, 2.5, 10.0])
}
```

A histogram without buckets is exposed as a summary with `quantile` labels, so it has no `_bucket` series
for `histogram_quantile` or an alert. `init` returns `TelemetryError::InvalidHistogramBuckets` for bounds
that are empty, unordered or infinite, and for a metric that already has buckets.

## Disabling the OpenTelemetry SDK

`OTEL_SDK_DISABLED=true` (case-insensitive) skips the tracer provider, OTLP exporter, span processor,
and exporter background tasks. Any other value, empty included, leaves the SDK on. The programmatic
`TelemetryBuilder::sdk_disabled` wins over the environment variable.

Structured logging and the Prometheus recorder stay active either way. Baukit owns those independently
of the OpenTelemetry SDK, so turning off trace export does not leave a process silent.

## Trace-validation builds

The `trace-validation` feature marks a build that writes TLA+ trace files. `init` then fails with
`TelemetryError::TraceValidationInRelease` when the environment is staging or production, so such a
binary never serves real traffic. `baukit-jobs/trace-validation` turns it on.

## Scope

The crate decides how signals are produced and where they go. It does not decide what a product
measures. Process identity, deployment environment, and log-format vocabulary come from `baukit-core`
and are re-exported here.

See the [observability guide](../../../docs/guide/observability.md) for how a
generated backend wires this crate, and
[ADR 0029](../../../docs/adr/0029-observability-contract.md) for the contract.

## Trace context for deferred work

`TraceContext::capture()` reads the current span's `traceparent` and
`tracestate` and the request id that `baukit-http` scopes. Store it with work
that runs later and call `link(&span)` on the span that runs it. The
`test-support` feature adds `testing::TraceCapture`, which records spans and
JSON log lines on the current thread for assertions.
