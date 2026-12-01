# Changelog

All notable changes to `baukit-trace` are documented here.

## [Unreleased]

## [0.35.1] - 2026-12-01

- The consumer recipe takes `baukit-trace` from the workspace, so `cargo package --workspace`
  verifies it and the train's crates reach crates.io. 0.35.0 was never published there.

## [0.35.0] - 2026-12-01

- New crate: trace event schema v1 encoder, `TraceSink` port with an NDJSON file adapter, a no-op
  adapter and `SelectedTraceSink`, a Lamport clock, and the `trace_event!` macro behind the
  `trace-validation` feature.
