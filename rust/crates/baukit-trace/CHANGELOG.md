# Changelog

All notable changes to `baukit-trace` are documented here.

## [Unreleased]

- New crate: trace event schema v1 encoder, `TraceSink` port with an NDJSON file adapter, a no-op
  adapter and `SelectedTraceSink`, a Lamport clock, and the `trace_event!` macro behind the
  `trace-validation` feature.
