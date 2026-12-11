# Runtime assertions

`baukit-trace` has four macros that state what the code relies on. They never panic. Each returns a
`bool`, so the code takes its error branch, and each failure counts in
`baukit_assertion_failures_total{id, kind}`. Tests, the gate and production all read the same
calls.

| Macro | Fails when |
|---|---|
| `always!(cond, "id")` | `cond` is false on any run |
| `unreachable!("id")` | the line runs |
| `sometimes!(cond, "id")` | `cond` never held in any test process |
| `reachable!("id")` | the line never ran in any test process |

## State an invariant in code

```rust
use baukit_trace::{always, sometimes};

if !always!(lease.expires_at > now, "jobs.lease_live", { job: job_id }) {
    return Err(LeaseError::Expired);
}
sometimes!(attempts > 1, "jobs.retried");
```

The id is a string literal, unique in the repository, named `<area>.<rule>`. The fields after it go
only to the `assertion failed` log event. Put an `always!` where a wrong state would otherwise
corrupt data quietly: a second live lease, a cursor that moves back, a terminal row that changes.
Put a `sometimes!` or `reachable!` on a branch the tests must cover, such as a retry or a resync.

## Fail a test on a broken assertion

Call `baukit_test::assertions::check()` at the end of a test, or from a shared helper. It panics
with every `always!` and `unreachable!` failure the process recorded and clears them, so a test
that provokes one on purpose reads `baukit_test::assertions::failures()` instead.

A simulation checks its own invariants after every step. Put the rules that only hold across a
whole schedule there, and the rules one call can break into `always!`, so production counts them
too. [Simulation](simulation.md) shows how to write one and replay a failing seed.

## Check coverage

With `BAUKIT_ASSERT_OUTPUT=<dir>` set, every test process appends its outcomes to
`<dir>/assertions-<pid>.jsonl`. `scripts/assertion-coverage.py <dir>` then fails on a `sometimes!`
or `reachable!` under `rust/crates/*/src` that never held. baukit's `assertion-coverage` gate step
runs it after `rust-tests`.

## In production

A failed `always!` or `unreachable!` logs `assertion failed` at `error` under target
`baukit::assert`, which the OpenTelemetry layer exports as the span event `assertion.failed`. The
`BaukitAssertionFailed` alert fires on the counter, and
[its runbook](../runbooks/app/assertion-failed.md) says how to find the call site and what to
check first.
