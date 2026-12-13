---
name: baukit-simulation
description: Write or extend a deterministic simulation with baukit-sim, where seeded schedules of steps, crashes and clock jumps run a service against in-memory fakes and check invariants after every choice, then replay a failing seed with BAUKIT_SIM_SEED. Use when a service has rules that must hold across interleavings, crashes or time (leases, sync cursors, retries, expiry), when `make sim` fails, or when a new store needs a fake the simulation can use.
---

# Simulate a service with baukit-sim

A simulation drives a service through many seeded schedules. Each choice steps an actor, crashes one or moves paused tokio time, and after every choice the simulation checks its invariants. One seed always makes the same choices, so a failure replays from its seed alone. The full reference is `docs/guide/simulation.md` in the Baukit checkout; this skill is the working order.

A generated product already has one: `backend/tests/simulation.rs` runs `ItemService` on `InMemoryItemRepository` with writers and sync clients, and `make sim` runs it. Read it before you write a second one.

## 1. Write an invariant

- Name what must hold after any interleaving, in one sentence a reviewer can check: "a client that pulled to the end holds the owner's items", "at most one live lease per job", "a terminal row stays terminal".
- Keep the expected state in the simulation itself, updated only when a call succeeds, and compare the store against it in `check`. Do not read the expectation back from the code under test.
- A rule that a single call breaks (a write accepted after its lease ran out, a pull change at or before the cursor) is a `Violation` from `step`. A rule over the whole store goes in `check`, which runs after every choice.
- Use `baukit_sim::ensure(holds, || message)` and put the values that differ into the message.

## 2. Add a fake

The simulation trusts the fake, so the fake must agree with the real adapter first.

- Implement the port in memory next to the existing fake (`backend/crates/<app>-bin/src/memory.rs` holds `InMemoryItemRepository`). Key it the way the database keys it, owner first.
- Hold it equal to PostgreSQL with a differential test like `backend/tests/adapter_vs_fake.rs`: one generated command stream against both, every output compared.
- Take time from a `baukit_core::clock::Clock` port and randomness from `baukit_core::rng::Rng`. Inside a simulation pass `SimContext::clock()`, and take ids and random choices from `SimContext` (`below`, `index`, `chance`, `next_u64`). The system clock or `Uuid::now_v7` only stay safe where the order of the values never changes an answer.

## 3. Wire the simulation

- Implement `baukit_sim::Simulation`: `actors`, `setup`, `step(actor)`, `crash(actor)` (drop what the actor holds in memory, as a restart would) and `check`.
- Run it from a `#[test]` with `run_env_seeds(&SimConfig::new("<name>"), 200, |_| MySim::new())`.
- Add a `mod` line for the file to `backend/tests/main.rs`, and add its name to `make sim` when it is not `simulation.rs`.
- Prove it bites: plant a bug in the fake (a delete that does not bump the revision, a filter with `<=` instead of `<`), run `make sim`, see it fail with a seed, then revert.

## 4. Reproduce a seed

A failure prints the step, the violation and the last choices, and ends in `reproduce with BAUKIT_SIM_SEED=<n>`.

```sh
BAUKIT_SIM_SEED=<n> make sim
```

Only that seed runs, with the same choices and times. Add a print or a breakpoint and run it again as often as needed. Fix the code, not the seed: when the fix lands, the same command passes. `BAUKIT_SIM_SEEDS=10000 make sim` runs more seeds before a release.

## 5. Reproduce from a cassette

A bug seen on testing or staging reproduces from a cassette instead of a seed. `docs/guide/replay.md` in the Baukit checkout is the reference.

- Turn on `[replay] capture = true` in that environment's config and send the failing request again with `x-baukit-capture: 1`. Production refuses to start with capture on.
- Copy `<request id>.ndjson` from the cassette directory into the backend's test fixtures. It holds only redacted values, and it is gone after 7 days.
- Load it with `baukit_test::replay::load(path, &redactor)`, using the same `[replay] key`, and call `baukit_test::replay::run(&cassette, &redactor, |setup| ...)`. Give `setup.transport` to every `GuardedClient` and `setup.clock` to the services that read time.
- Assert `outcome.matches()` on the code before the fix and see it fail, then fix the code until it passes. A call the cassette has no recording for fails with `EgressError::Unrecorded` instead of reaching the network.

## Verify

- `make sim` passes, and a planted bug fails it with a seed that replays.
- A replay test from a cassette failed before the fix and passes after it.
- `cargo clippy --manifest-path backend/Cargo.toml --all-targets -- -D warnings` stays clean.
- The differential test of every fake the simulation uses passes with `--include-ignored`.
