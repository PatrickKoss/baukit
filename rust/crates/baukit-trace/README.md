# baukit-trace

`baukit-trace` writes the trace files that TLC checks against the TLA+ models in `models/`. A
test runs the real code, the code writes one NDJSON line per protocol step, and a trace spec
accepts the file only if some behavior of the model produces it. The line format is the trace
event schema v1 in [`fixtures/trace`](../../../fixtures/trace/README.md); the tests replay every
vector there.

The sinks are a test tool. With the `trace-validation` feature off, `trace_event!` writes no file
and evaluates no `args`, `state`, `vc`, `seq` or sink. It emits one `tracing` event with target
`baukit::protocol` on the current span instead, so production builds export each protocol step as
an OpenTelemetry span event. The feature turns the sink on as well.

## Protocol events in production

The event carries `protocol.model`, `protocol.node`, `protocol.event` and one `protocol.<key>` per
entry of the optional `otel: { key: value }` section, which goes after `vc`:

```rust,ignore
trace_event!(sink, model: "JobLease", node: worker, event: "Claim",
    otel: { attempt: attempt, outcome: "claimed" },
    args: { job: job_id },
    state: {});
```

Only put values in `otel` that may leave the process: enum states and counts, never ids of people,
sessions or jobs. Each value implements `tracing::Value`. Outside a span the macro emits nothing,
and on a span the sampler dropped the OpenTelemetry layer exports nothing.

Code that runs in every build, such as a facade in front of a feature-gated sink, calls
`protocol_event!` instead. It takes the model, node, event and the same optional field section, and
needs no sink:

```rust,ignore
protocol_event!("JobLease", "worker", "Claim", { attempt: attempt });
```

Call it once per step. When the same step also writes a line through a sink, build that line with
`TraceRecord::new` and `TraceSink::emit`, so the span event is not emitted twice. baukit-jobs,
baukit-auth, baukit-sync, baukit-erasure and baukit-suite follow this pattern, with roles as nodes
and no ids in the fields.

## Expected refusals

`log_failure` runs the body of a use case and logs its error once: an expected refusal at INFO, every
other error at WARN. The error type implements `ExpectedRefusal` from `baukit_core::refusal`. The
[observability guide](../../../docs/guide/observability.md#expected-refusals) has an example.

## Runtime assertions

`always!`, `sometimes!`, `reachable!` and `unreachable!` state invariants in production code. Each
takes a string literal id, optional `{ key: value }` fields, and returns `bool`, so the caller can
take an error branch. None of them panics.

```rust,ignore
if !always!(lease_count <= 1, "jobs.one_live_lease", { leases: lease_count }) {
    return Err(JobError::LeaseConflict);
}
sometimes!(attempt > 1, "jobs.retried");
```

- `always!` fails when its condition is false. One that never runs passes.
- `sometimes!` passes once its condition held in some test process.
- `reachable!` passes once it ran in some test process.
- `unreachable!` fails when it runs.

A failure of `always!` or `unreachable!` increments `baukit_assertion_failures_total{id, kind}` and
logs `assertion failed` at `error` with target `baukit::assert`, which the OpenTelemetry layer
exports as the span event `assertion.failed`. The fields go only to that event. In tests,
`baukit_test::assertions::check()` panics on the failures the process recorded.

When `BAUKIT_ASSERT_OUTPUT` names a directory, each process appends one JSONL line per distinct
outcome to `assertions-<pid>.jsonl` there. The gate's `rust-tests` step reads those files
and fails on a `sometimes!` or `reachable!` id that never held in any process.

## What it has

| Item | What it does |
|---|---|
| `TraceRecord` | One step: model, node, event, `args`, `state` and an optional vector clock. |
| `TraceValue`, `TraceMap` | Strings, `i64`, booleans, lists and maps. There is no null or float variant. |
| `encode_line` | Encodes one schema v1 line from `seq`, `clock` and a record. |
| `TraceSink` | The port: `emit`, `emit_with_seq`, `send_clock`, `observe_clock` and `finish`. |
| `NdjsonFileSink` | Writes `<dir>/<model>/<test>-<seed>.ndjson`, one file per model, each with its own `seq`. |
| `NoopTraceSink` | Drops every event. |
| `SelectedTraceSink` | `from_env` picks the file sink when `BAUKIT_TRACE_DIR` is set, else the no-op sink. |
| `LamportClock`, `SeqCounter` | The clock the sink stamps on every line and the per-file counter. |
| `tracestate_with_clock`, `tracestate_clock` | Write and read the clock as the `baukit=lc:<n>` W3C tracestate entry. |

`emit` never returns an error, so instrumented code needs no error path. The sink keeps the first
failure (an invalid key, a bad model name, an I/O error), drops later events, and `finish` returns
it. Call `finish` at the end of every traced test, or a truncated trace reaches TLC.

`emit_with_seq` writes the `seq` the caller hands it, such as a database sequence value, so files
from several processes merge into one order. After the first such line, plain `emit` repeats the last
shared `seq`, and the line sorts after it by `clock`. `send_clock` ticks the clock before a message
leaves the process; the receiver passes the value to `observe_clock`, which moves its clock to the
larger of the two plus one.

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

## Lines from several processes

With the `postgres` feature, `baukit_trace::database` puts lines from several processes into one
order. Each line goes into the `baukit_trace_events` table with a `seq` taken from the
`baukit_trace_seq` sequence (baukit-jobs migration 0010 creates it), in the same transaction as
the change it describes. A rolled-back change takes its line with it. `DatabaseTrace::record_next`
takes the next `seq` and inserts the line, `DatabaseTrace::prepare` creates the table when it is
missing, and `database_trace_lines` reads every line back in `seq` order for `models/trace-check.sh`
or `baukit models trace --collect`. baukit-jobs (JobLease), baukit-erasure (ErasureSaga) and
baukit-auth (the ErasureSaga `Login`) write through it.

A login without `CREATE` on the schema cannot create the table. Call
`baukit_trace::database::create_events_table` after the migrations, with the login that ran them, and
grant the other login `SELECT` and `INSERT` on it. The fixtures of `baukit-test` do both for their app
role with the feature `baukit-test/trace-validation`.

## Writes are synchronous

The file sink writes each line with `std::fs` inside `emit`. Lines are small and the sink only runs
in tests, so it does not need an async file API.
