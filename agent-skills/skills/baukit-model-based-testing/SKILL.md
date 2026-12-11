---
name: baukit-model-based-testing
description: Test a stateful component against a small reference model with proptest-state-machine in Rust or fast-check commands in TypeScript, so random operation sequences compare every decision and a failure shrinks to the shortest diverging sequence. Use when a store, queue, session family, sync client or saga has rules over sequences of calls, when example tests keep missing an ordering bug, or when the same port has a memory and a real adapter that must agree.
---

# Test a component against a reference model

A model-based test keeps a plain in-memory model of what the component should do, generates random sequences of operations, runs each operation on the model and on the real component, and compares the answers after every step. It finds ordering bugs that example tests miss, and it shrinks a failure to the shortest sequence that still diverges.

Use it for sequences. A pure function wants a property test; a protocol across processes wants a TLA+ model (`baukit-model`) and, when its code emits events, a trace check against that model.

## Examples in Baukit

| Component | Test |
|---|---|
| Rate-limit buckets, memory and Redis | `rust/crates/baukit-ratelimit/tests/state_machine.rs` |
| Job leases on PostgreSQL, with traces | `rust/crates/baukit-jobs/tests/postgres_state_machine.rs` |
| Refresh-token session families | `rust/crates/baukit-auth/src/browser_session/session_family_model_tests.rs` |
| Erasure saga | `rust/crates/baukit-erasure/tests/saga_model.rs` |
| Sync pull and push | `rust/crates/baukit-sync/tests/sync_model.rs` |
| Signed-event inbox | `rust/crates/baukit-suite/tests/inbox_model.rs` |
| Sync client, memory and Dexie stores | `typescript/packages/sync-client/src/sync-model.test.ts` |

Read one beside your component before writing the first test. Product templates do not ship `proptest-state-machine`; add it to the product's workspace dependencies at the version Baukit pins in `rust/Cargo.toml`.

## 1. Write the model

- State: the least the component's answers depend on. Plain arrays, maps and counters; no I/O, no clock.
- Transitions: an enum of the operations a caller can make, with small argument ranges (three keys, amounts up to six). Small ranges make collisions, limits and empty states common.
- `apply`: what the component should answer for each transition and the next state. Write it from the spec or the docs, not by reading the implementation.
- Fix time. Pick quotas, leases and TTLs so a case never crosses them, or make time an explicit `Advance(seconds)` transition the test applies to a fake clock.

## 2. Run it in Rust

```rust
impl ReferenceStateMachine for Buckets {
    type State = Model;
    type Transition = Transition;
    fn init_state() -> BoxedStrategy<Model> { /* empty state */ }
    fn transitions(_: &Model) -> BoxedStrategy<Transition> { /* prop_oneof! with weights */ }
    fn apply(model: Model, transition: &Transition) -> Model { /* expected answer and next state */ }
}

let mut runner = TestRunner::new(Config { cases: CASES, failure_persistence: None, ..Config::default() });
let outcome = runner.run(&Buckets::sequential_strategy(1..=STEPS), |(model, transitions, _)| {
    /* apply each transition to the model and the store, fail on the first difference */
});
```

On `TestError::Fail`, print the reason and the minimal transition list, as the rate-limit test does. Give each case a fresh key space or database (`baukit_test` fixtures) so cases do not share state. Run the same check against every adapter of the port: the memory store as a plain test, the real one under testcontainers with `#[ignore = "requires Docker; ..."]`, which the gate runs with `--include-ignored`.

Add `preconditions` only when the real API forbids a call in some state (releasing a lease you do not hold may be legal; then keep it and model the answer).

## 3. Run it in TypeScript

`fast-check` commands do the same: one class per operation with `check(model)` and `run(model, real)`, then `fc.assert(fc.asyncProperty(fc.commands(all, { maxCommands }), (commands) => fc.asyncModelRun(setup, commands)), { numRuns })`. Compare the answer inside `run` with `expect`. Run it against every store the package ships, as `sync-model.test.ts` does for memory and Dexie.

## 4. Prove it can fail

Break the component on purpose (flip a comparison, drop a write), run the test, and see it print a short diverging sequence. Restore the code. A model test that never failed proves nothing. If the bug lives in a file a `Mutant:` header guards, declare the mutant there so `baukit check proofs` keeps checking it.

## 5. Keep it fast and deterministic

- Pick `CASES` and `STEPS` so the memory run takes under a few seconds. Raise them in a nightly job, not in the gate.
- `failure_persistence: None` keeps regression files out of the tree. When a failure teaches something, add the shrunk sequence as a plain example test.
- No wall clock, no random seeds outside the runner, no shared global state.

## Verify

- The test runs against each adapter of the port, with the Docker ones under `--include-ignored`.
- Breaking the component once made it fail with a short sequence, and the code is restored.
- `baukit check` and the crate or package tests pass.
