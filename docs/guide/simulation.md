# Simulate a service

`baukit-sim` runs a service through many seeded schedules of steps, crashes and clock jumps, and
checks its invariants after every one. A seed replays the same run byte for byte, so a failure
found by seed 4817 in a nightly run reproduces on your machine with `BAUKIT_SIM_SEED=4817`. This
page shows how to write a simulation, run it, replay a failing seed and check its traces against a
TLA+ model.

## Add the crate

```toml
[dev-dependencies]
baukit-sim = { version = "0.41" }
```

The code under test must take time and randomness as ports (`baukit_core::clock::Clock`,
`baukit_core::rng::Rng`), and its stores must have an in-memory fake that the differential tests
hold equal to PostgreSQL. The simulation trusts the fake, so test the fake first.

## Write a simulation

Implement `baukit_sim::Simulation`:

- `actors()` returns how many actors the driver picks from, for example worker slots plus an API
  caller.
- `setup` seeds the data.
- `step(actor)` runs one step of that actor against the fake: claim, finish, request a cancel.
  Return a `Violation` when a call breaks a protocol rule, for example a write accepted after
  its lease ran out.
- `crash(actor)` drops what the actor holds in memory, as a restart would.
- `check` tests the invariants over the whole store: attempts never drop, a terminal row stays
  terminal, at most one live lease per job.

Read time from `SimContext::clock()` and take ids and random choices from `SimContext`, never from
the system clock or `Uuid::now_v7`. Anything else makes a seed replay differently.

Then run the seeds from a test:

```rust
#[test]
fn leases_hold_on_every_seed() -> Result<(), baukit_sim::SimError> {
    baukit_sim::run_env_seeds(&baukit_sim::SimConfig::new("leases"), 200, |_| LeaseSim::new())?;
    Ok(())
}
```

The driver runs each seed on a fresh current-thread tokio runtime with paused time. A short tick
or a jump past `SimConfig::long_jump` moves time with `tokio::time::advance`, so a 60 second lease
expires without waiting. `crates/baukit-sim/tests/job_lease.rs` is a complete example.

## In a generated product

`baukit new` writes `backend/tests/simulation.rs`, which runs `ItemService` on
`InMemoryItemRepository` with two writers and three sync clients that crash and pull again. It
checks that the store holds what the writers wrote and that a client that pulled to the end holds
the owner's items. `make sim` runs it. The `baukit-simulation` skill walks through adding an
invariant, a fake and a second simulation. Rules one call can break also belong in an `always!`, so
production counts them; [Runtime assertions](assertions.md) covers those.

## Replay a failing seed

A failure prints the step, the violation and the last choices, and ends in a line like
`reproduce with BAUKIT_SIM_SEED=3`. Run the same test with that variable set:

```sh
BAUKIT_SIM_SEED=3 cargo test -p my-service --test integration simulation
```

Only that seed runs, with the same choices and times. Add a `println!` or a breakpoint and run it
again as often as you need. `BAUKIT_SIM_SEEDS=100000` runs more seeds; baukit's nightly workflow
runs `make sim-long` with that many.

## Check traces against a model

Record an event with `SimContext::record` wherever the code does what a model action names. The
lines use the trace schema of `models/README.md`. With the `trace-validation` feature and
`BAUKIT_TRACE_DIR` set, the first eight seeds and every failing seed write
`<dir>/<Model>/<test>-<seed>.ndjson`, and `models/trace-check.sh <dir>/<Model>` checks each file
against `models/<Model>/<Model>Trace.tla`. baukit's `model-traces` gate step does that for the
JobLease, ErasureSaga and KeyRotation simulations. `models/JobLease/traces/sim_seed4.ndjson` is the trace of
JobLease seed 4. `sim_seed22.ndjson` and `sim_seed47.ndjson` in `models/ErasureSaga/traces/` are the
traces of those ErasureSaga seeds, and `sim_seed7.ndjson` and `sim_seed150.ndjson` in
`models/KeyRotation/traces/` those of the KeyRotation seeds.

`crates/baukit-sim/tests/erasure_saga.rs` runs the production erasure code: `MemoryErasureService`
and `IdentityDeletionHandler` on `MemoryJobStore`, with time from `SimClock`. Two erase requests, a
user who logs in and writes, identity workers and an operator take turns. Each process is a future
that the test polls by hand. It stops where the product's erasure or the identity provider would
run, and dropping it there is the crash. A fake provider answers with success, errors, bare 404s or
nothing in time.

The test runs its seeds in two scopes:

- The model scope takes only steps that `ErasureSaga.tla` has, and its traces go to
  `models/trace-check.sh`.
- The other scope adds what the model has no step for, or what would change the golden seeds. A user onboards again and starts a second
  erasure, the provider deletes the account but its answer is lost, a worker dies before it records
  a failure, or a worker misses that it lost its lease. These runs write no trace files.

A third run requeues the failed job on the job store alone, and the test checks that the operation
stays failed.

After every choice the test compares the store with a ledger of the commits it saw. An operation
only leaves `pending` once, unless an operator requeues its job. It is failed exactly while its job
is failed, and it completes only when the account and the job are gone. Rows written after a new
login survive a replay of the first erasure and go with the second one. After a requeue and a
provider that answers, the operation completes and the next login can write.

Each fault has an entry in the `Reached` list, and the test fails when a full run never reaches one
of them. Do the same in your own simulation, or a fault that stopped happening looks like a pass.

## Simulate a network

For a client and a server that talk over HTTP, run both as hosts of a
[turmoil](https://docs.rs/turmoil) simulation seeded with `Builder::rng_seed(seed)`. Partition,
hold and release the link from the loop that calls `Sim::step`, and heal it before the end so the
client can converge. Take the seeds from `SeedPlan::from_env` and report a failure as a
`SimFailure`, so it prints the same `BAUKIT_SIM_SEED` line. `crates/baukit-sim/tests/sync_pull.rs`
does this for a sync pull against `MemorySyncStore`.
