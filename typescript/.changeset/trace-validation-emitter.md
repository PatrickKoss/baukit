---
'@baukit/trace-validation': minor
---

Adds `@baukit/trace-validation`, the TypeScript emitter for TLA+ trace validation. `encodeLine` writes trace event schema v1 lines with the same bytes as the Rust crate `baukit-trace`, `NdjsonFileSink` writes `<dir>/<model>/<test>-<seed>.ndjson`, and `selectTraceSink` picks it when `BAUKIT_TRACE_DIR` is set. Take it as a dev dependency and import it only from `*.test.ts` files.
