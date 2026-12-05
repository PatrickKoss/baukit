# `@baukit/trace-validation`

Trace events for TLA+ trace validation, written by TypeScript tests. A test runs the real code, the
code under test writes one NDJSON line per protocol step, and `models/trace-check.sh` accepts the file
only if some behavior of the model produces it. The lines are the trace event schema v1 in
[`fixtures/trace`](../../../fixtures/trace/README.md), byte for byte the same as the Rust crate
[`baukit-trace`](../../../rust/crates/baukit-trace/README.md). The tests replay every vector there.

The package is a test tool. Add it to `devDependencies` and import it only from `*.test.ts` files. A
test in this package scans every workspace package and fails when one lists it in `dependencies`,
`peerDependencies` or `optionalDependencies`, or imports it from any other file, so it cannot reach a
production bundle.

## Exports

| Export                           | What it does                                                                                                                                       |
| -------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| `encodeLine(seq, clock, record)` | Encodes one schema v1 line. Throws `TraceError` for an invalid key, name or counter.                                                               |
| `TraceRecord`, `TraceValue`      | One step: `model`, `node`, `event`, `args`, `state` and an optional vector clock `vc`. Values are strings, integers, booleans, arrays and objects. |
| `TraceSink`                      | The port: `emit`, `sendClock`, `observeClock` and `finish`.                                                                                        |
| `NdjsonFileSink`                 | Writes `<dir>/<model>/<test>-<seed>.ndjson`, one file per model, each numbering its lines from 1.                                                  |
| `NoopTraceSink`                  | Drops every event.                                                                                                                                 |
| `selectTraceSink(run, env)`      | The file sink when `BAUKIT_TRACE_DIR` is set in `env`, else the no-op sink.                                                                        |
| `traceSinkFromEnv(run)`          | `selectTraceSink` over `process.env`.                                                                                                              |
| `TraceRun`                       | Names a run: ASCII letters, digits, `_` and `-`, plus a seed.                                                                                      |
| `LamportClock`                   | The clock the file sink stamps on every line.                                                                                                      |

Integers are `number` when they are safe integers and `bigint` otherwise, up to the signed 64-bit
range. A float or an unsafe `number` throws `TraceError` with kind `invalid_value`, because the schema
has no floats and an unsafe `number` has already lost digits.

`emit` never throws, so the test code needs no error path. The sink keeps the first failure, drops later
events, and `finish` throws it. Call `finish` at the end of every traced test, or a truncated trace reaches
TLC.

## Example

```ts
import { traceSinkFromEnv, TraceRun } from '@baukit/trace-validation';

const sink = traceSinkFromEnv(new TraceRun('c02_lifecycle', run));
sink.emit({
  model: 'ClientAccountSwitch',
  node: 'tab1',
  event: 'Deliver',
  args: { op: 'select' },
  state: { active: 'account-a' },
});
sink.finish();
```

The first user is the C-02 test in `@baukit/data-contracts`, checked against
[`models/ClientAccountSwitch`](../../../models/ClientAccountSwitch/README.md) by the `model-traces` gate
step.
