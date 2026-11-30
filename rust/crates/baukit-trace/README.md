# baukit-trace

`baukit-trace` writes the trace files that TLC checks against the TLA+ models in `models/`. A
test runs the real code, the code writes one NDJSON line per protocol step, and a trace spec
accepts the file only if some behavior of the model produces it. The line format is the trace
event schema v1 in [`fixtures/trace`](../../../fixtures/trace/README.md); the tests replay every
vector there.

The crate is a test tool. Production code never depends on it: a consumer takes it as an optional
dependency behind its own `trace-validation` feature, and with that feature off the `trace_event!`
calls expand to nothing.

## What it has

| Item | What it does |
|---|---|
| `TraceRecord` | One step: model, node, event, `args`, `state` and an optional vector clock. |
| `TraceValue`, `TraceMap` | Strings, `i64`, booleans, lists and maps. There is no null or float variant. |
| `encode_line` | Encodes one schema v1 line from `seq`, `clock` and a record. |
| `TraceSink` | The port: `emit`, `observe_clock` and `finish`. |
| `NdjsonFileSink` | Writes `<dir>/<model>/<test>-<seed>.ndjson`, one file per model, each with its own `seq`. |
| `NoopTraceSink` | Drops every event. |
| `SelectedTraceSink` | `from_env` picks the file sink when `BAUKIT_TRACE_DIR` is set, else the no-op sink. |
| `LamportClock`, `SeqCounter` | The clock the sink stamps on every line and the per-file counter. |

`emit` never returns an error, so instrumented code needs no error path. The sink keeps the first
failure (an invalid key, a bad model name, an I/O error), drops later events, and `finish` returns
it. Call `finish` at the end of every traced test, or a truncated trace reaches TLC.

A test names its run explicitly with `TraceRun::new(test, seed)`. The name may use ASCII letters,
digits, `_` and `-`. Nothing is inferred from thread names.

## Consumer recipe

`consumer-recipe/` is a workspace crate that follows these steps, and `tests/consumer_recipe.rs`
builds it with the feature off and on.

1. Add the optional dependency and a feature that turns on both the dependency and its macro:

   ```toml
   [features]
   trace-validation = ["dep:baukit-trace", "baukit-trace/trace-validation"]

   [dependencies]
   baukit-trace = { workspace = true, optional = true }
   ```

2. At the crate root, import the macro when the feature is on and define an empty one when it is
   off. `macro_rules!` resolves `cfg` in the crate that expands it, and with the feature off the
   `baukit_trace` path does not exist, so the consumer needs its own fallback:

   ```rust,ignore
   #[cfg(feature = "trace-validation")]
   use baukit_trace::trace_event;

   #[cfg(not(feature = "trace-validation"))]
   macro_rules! trace_event {
       ($($tokens:tt)*) => {};
   }
   ```

3. Hold the sink in a field that exists only with the feature, and emit after the commit, where
   the effect becomes visible:

   ```rust,ignore
   pub struct Store {
       pool: PgPool,
       #[cfg(feature = "trace-validation")]
       trace: baukit_trace::SelectedTraceSink,
   }

   trace_event!(self.trace, model: "JobLease", node: worker, event: "Claim",
       args: { job: job_id },
       state: { status: "running", attempt: attempt });
   ```

   An optional `vc: { "w1" => 3, "api" => 5 },` after `event` adds a vector clock. The macro
   borrows the sink and awaits `emit`, so it belongs in an `async` function.

4. With the feature off the macro arguments are never evaluated. A value computed only for the
   trace is then unused, so compute it inside the macro call.

5. Turn the feature on in tests only: `cargo test -p <crate> --features trace-validation`, with
   `BAUKIT_TRACE_DIR` set. `cargo tree -e features` on a product build must not list
   `baukit-trace`.

## Writes are synchronous

The file sink writes each line with `std::fs` inside `emit`. Lines are small and the sink only runs
in tests, so it does not need an async file API.
