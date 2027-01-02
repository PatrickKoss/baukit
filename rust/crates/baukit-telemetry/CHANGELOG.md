# Changelog

All notable changes to `baukit-telemetry` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

## [0.53.0] - 2026-12-29

## [0.52.0] - 2026-12-25

### Breaking

- `TelemetryError` has the variant `InvalidHistogramBuckets { metric, problem }`. A `match` without a wildcard needs an arm for it.
- `mcp_request_duration_seconds`, `mcp_authentication_policy_duration_seconds` and `mcp_tool_duration_seconds` have buckets. Prometheus gets `_bucket` series and no longer a `quantile` label. Move queries that read the label, see `docs/migrations/histogram-buckets.md`.

### Added

- `TelemetryBuilder::histogram_buckets(metric, buckets)` gives a histogram of the product its buckets. `init` fails for bounds that are empty, infinite or not in rising order, and for a metric that already has buckets.
- `init` installs a panic hook. Each panic writes one error line `panicked` with the target `baukit::panic`, `code.filepath` and `code.lineno`, and counts in `panics_total{file, line}`. Neither has the text of the panic. When the log filter hides the line, it goes to standard error. A hook that the process installed before `init` still runs.
- `testing::TraceCapture::install_with_rust_log(directives)` (feature `test-support`) captures with the filter that `RUST_LOG` would give.

### Changed

- Outside the local environment, standard error no longer has the text of a panic or the backtrace of `RUST_BACKTRACE`, because the text can hold user data.
- `RUST_LOG=debug` no longer shows the debug lines of `hyper_util`, `reqwest`, `rustls` and `tonic`, which can name hosts and headers, and `rustls_platform_verifier` is off. A directive that names the target, such as `hyper_util=debug`, shows them. One for a module, such as `hyper_util::client=debug`, applies to that module only. The same holds for a log level raised at run time.
- For `rmcp`, only a directive that names `rmcp` itself lifts the limit. Before, any directive whose target starts with `rmcp` did.
- The histograms that a product registers with `histogram_buckets` get exemplars, as those of baukit do.

## [0.51.4] - 2026-12-23

### Fixed

- The span export now redacts the error text of a span, its name, the attributes of its links and lists of
  texts. Before, the error of an `#[instrument(err)]` function reached the collector as it was, so an email
  address or a password in that text did too.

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

### Added

- `record_credential_lifetime` reports when a loaded certificate or token was issued and when it expires.

## [0.44.0] - 2026-12-12

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

## [0.42.0] - 2026-12-11

- The log layers drop `baukit::protocol` events, which reach only the OpenTelemetry layer. The filter adds `baukit::protocol=info` unless the directives name that target. `TraceCapture` applies the same log filter.
- `TelemetryBuilder::init` reads `OTEL_TRACES_SAMPLER` (`always_on`, `always_off`, `traceidratio` and the `parentbased_` forms) and `OTEL_TRACES_SAMPLER_ARG`. The builder's `sampling_ratio` is the fallback. A bad value fails `init` with `TelemetryError::Sampler`.
- `TraceCapture::protocol_events` returns the attributes of every `baukit.protocol` span event in timestamp order, so tests can assert the exact keys an emitter exports.

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

## [0.37.0] - 2026-12-03

- `LogLevelControl::validate` checks directives and a TTL the way `raise` does, without a runtime and without touching the filter.
- `scope_request_id` returns the task-local scope future directly instead of wrapping it in an `async fn`, so the scoped future is stored once, not twice.
- `Telemetry::log_level` returns a `LogLevelControl` that raises the process filter for a bounded time and reverts it from a Tokio task. Directives naming `rmcp` are refused. `TelemetryError::LogFilter` reports a configured filter the reload layer cannot hold.
- `init` wraps the Prometheus recorder in `ExemplarRecorder`, which keeps the latest sampled `trace_id` per bucket of `http_request_duration_seconds`, `egress_request_duration_seconds`, `db_pool_acquire_duration_seconds` and `worker_job_duration_seconds`. `Telemetry::exemplars` returns the `ExemplarStore`, whose `render_openmetrics` turns the exporter text into OpenMetrics with those exemplars and escapes `"` in HELP text.

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

- New `trace-validation` feature. `init` fails with `TelemetryError::TraceValidationInRelease` in staging and production when it is on, so a trace build never serves real traffic.
- `testing::TraceCapture` now records spans whose callsites another test thread hit first. tracing-core cached `never` for them while the capture was the only registered dispatcher.

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

- Add `TraceContext`, `current_trace_headers`, `scope_request_id` and `current_request_id`, and the `test-support` feature with `testing::TraceCapture` for asserting spans, links and log lines in tests.

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

## [0.33.0] - 2026-11-28

## [0.32.0] - 2026-11-27

- The HTTP duration histogram gains a 30 s bucket, so requests near the default request timeout are visible. `egress_request_duration_seconds` uses the same buckets.
- `init` refreshes `process_cpu_seconds_total`, `process_resident_memory_bytes`, `process_open_fds`, `process_max_fds` and `process_start_time_seconds` every 5 s on a background thread (`record_process_metrics` for a manual refresh). With the default `tokio-metrics` feature and inside a Tokio runtime it also records `tokio_runtime_workers`, `tokio_runtime_alive_tasks`, `tokio_runtime_global_queue_depth` and `tokio_runtime_busy_seconds_total`.

## [0.31.0] - 2026-11-26

### Fixed

- OTLP span export applies the stdout log redaction to span attributes, event names and event attributes. The rules also cover `secret`, `credential`, `api_key`, `private_key`, `session`, `key`, `auth_code` and `code_verifier` fields, plus `?code=` in text. Bare `code` stays readable because it carries error codes.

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

### Changed

- The log filter caps `rmcp` at `info`, whatever `RUST_LOG` or `TelemetryBuilder::filter` say, because stock `rmcp` logs tool arguments at `trace`. A directive that names `rmcp` itself, such as `rmcp=debug`, wins. Products can drop their own capped filter.

## [0.19.2] - 2026-11-08

## [0.19.1] - 2026-11-08

## [0.19.0] - 2026-11-07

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

## [0.10.32] - 2026-10-21

## [0.10.31] - 2026-10-20

- Release the coordinated baukit 0.10.31 train.

## [0.10.30] - 2026-10-20

- Release the coordinated baukit 0.10.30 train.

## [0.10.29] - 2026-10-15

## [0.10.28] - 2026-10-14

## [0.10.27] - 2026-10-14

## [0.10.26] - 2026-10-13

## [0.10.25] - 2026-10-13

## [0.10.24] - 2026-10-13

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

- Breaking: moved to OpenTelemetry 0.33 and tracing-opentelemetry 0.34. The re-exported
  `opentelemetry` crate and `OpenTelemetrySpanExt` now come from those versions, so products
  that name OpenTelemetry types must match them. The OTLP exporter now retries a failed export
  up to three times with exponential backoff, which is the upstream default.

## [0.5.2] - 2026-09-30

## [0.5.1] - 2026-09-29

## [0.5.0] - 2026-09-28

## [0.4.0] - 2026-09-12

## [0.3.0] - 2026-09-04

## [0.2.1] - 2026-09-03

## [0.2.0] - 2026-09-03

## [0.1.2] - 2026-09-01

## [0.1.1] - 2026-09-01

## [0.1.0] - 2026-08-25

### Added

- First public release of `baukit-telemetry`.
