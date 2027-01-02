# Changelog

All notable changes to `baukit-trace` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

## [0.53.0] - 2026-12-29

### Changed

- `database::create_events_table` takes a pool or a connection.

## [0.52.0] - 2026-12-25

### Added

- `database::create_events_table` creates `baukit_trace_events` in the step that runs the migrations, for processes whose login may not create tables.
- `log_failure(attempt)` logs the error of a service method once. An expected refusal writes `request refused` at INFO and leaves the span without an error. A fault writes WARN and marks the span as failed.

### Changed

- `DatabaseTrace::prepare` creates the table only when it is missing, so it needs no `CREATE` on the schema once the table exists.

## [0.51.4] - 2026-12-23

### Changed

- `NdjsonFileSink` writes a line with a fixed text and its first error to stderr when it loses an event.
  Before, only `finish` returned the error, which a service never calls.

- `TraceError::InvalidKey` and `InvalidName` hold a `TextFault`, the kind of fault and its byte position,
  instead of the rejected text. The text can be personal data, and the sink prints its first error to stderr.

### Added

- `report_lost_events(reason)` writes the same line for traced code that drops an event before the sink sees it. `trace-e2e.sh` fails a run whose service logs hold it.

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

## [0.44.0] - 2026-12-12

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

- Runtime assertions `always!`, `sometimes!`, `reachable!` and `unreachable!` return `bool` and never panic. A failed `always!` or reached `unreachable!` increments `baukit_assertion_failures_total{id, kind}` and logs `assertion failed` (span event `assertion.failed`). With `BAUKIT_ASSERT_OUTPUT` set, each process writes its outcomes as JSONL for the `assertion-coverage` gate step. The crate now depends on `metrics`.

## [0.42.0] - 2026-12-11

- `trace_event!` emits a `tracing` event with target `baukit::protocol` on the current span in every build, carrying the model, node, event and the fields of a new optional `otel: { … }` section. `args` and `state` stay sink-only. The crate now depends on `tracing`.
- New `protocol_event!(model, node, event, { key: value })` emits the same `baukit.protocol` span event as `trace_event!` without a sink, for code that runs in every build. Call it once per step and keep `trace_event!` out of that step.

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

## [0.37.0] - 2026-12-03

- The `postgres` feature adds `baukit_trace::database`: `DatabaseTrace`, `TraceTx`, `next_seq`, `seq_value` and `database_trace_lines`, moved from baukit-jobs, so every crate orders its lines through `baukit_trace_seq` and `baukit_trace_events`. `TraceError::Database` wraps the sqlx error.

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

- `TraceSink::emit_with_seq` writes a caller-supplied `seq`, and `TraceSink::send_clock` ticks the Lamport clock for a message. `trace_event!` takes `seq: expr`. `tracestate_with_clock` and `tracestate_clock` carry the clock as the `baukit=lc:<n>` tracestate entry. After the first shared `seq`, `NdjsonFileSink` writes local events with the last shared `seq`.

## [0.35.1] - 2026-12-01

- The consumer recipe takes `baukit-trace` from the workspace, so `cargo package --workspace`
  verifies it and the train's crates reach crates.io. 0.35.0 was never published there.

## [0.35.0] - 2026-12-01

- New crate: trace event schema v1 encoder, `TraceSink` port with an NDJSON file adapter, a no-op
  adapter and `SelectedTraceSink`, a Lamport clock, and the `trace_event!` macro behind the
  `trace-validation` feature.
