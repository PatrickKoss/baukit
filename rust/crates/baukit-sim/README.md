# baukit-sim

`baukit-sim` runs a system through many seeded schedules and checks its invariants after every
step. One seed always gives the same choices, times and trace bytes, so a failure replays from its
seed alone. Add it as a dev-dependency:

```toml
[dev-dependencies]
baukit-sim = { version = "0.44" }
```

## The driver

Implement `Simulation` for the system under test: `actors()` names how many actors there are,
`step` runs one step of an actor, `crash` drops what an actor holds in memory, and `check` tests the
invariants. `run_seed(&config, seed, build)` starts a fresh current-thread tokio runtime with paused
time and, for each of `config.steps` choices, does one of three things with the seed's
`SplitMixRng`:

- steps a random actor,
- crashes a random actor (`crash_percent`),
- moves time with `tokio::time::advance`, either a short tick up to `max_tick` or a jump of at least
  `long_jump`, which expires any lease shorter than it (`jump_percent`).

After every choice it calls `check`. Give the code under test `SimContext::clock()`, a `SimClock`
whose wall and monotonic time follow paused tokio time, and take ids and payloads from
`SimContext::next_u64`, so nothing reads the system clock or the process's randomness.

## Seeds and failures

`run_env_seeds(&config, 200, build)` runs seeds 1 to 200. A failing seed returns a `SimError`
whose message names the step, the violation, the last choices, and ends in
`reproduce with BAUKIT_SIM_SEED=<n>`. Run the test again with that variable set and only that
seed runs. `BAUKIT_SIM_SEEDS=<count>` runs more seeds; `make sim-long` runs 100000 every night.

## Traces

`SimContext::record` appends a schema v1 trace event (see `models/README.md`) to the seed's
`SimTrace`. `seq` and `clock` count the lines, so the bytes depend only on the seed. With the
`trace-validation` feature and `BAUKIT_TRACE_DIR` set, the first `trace_files` seeds and every
failing seed write `<dir>/<model>/<test>-<seed>.ndjson`, and `models/trace-check.sh` checks them
against the TLA+ trace spec. The `model-traces` gate step does that for this crate's JobLease and
ErasureSaga simulations.

## Simulations in this crate

- `tests/job_lease.rs`: three worker slots and an API caller against `MemoryJobStore`, with
  crashes, lease expiry and cancellation requests. It traces the JobLease model's events and checks
  that no lease acts after it expired, attempts never drop and a terminal job stays terminal.
  `models/JobLease/traces/sim_seed4.ndjson` is seed 4's trace.
- `tests/erasure_saga.rs`: one subject's erasures through `MemoryErasureService` and
  `IdentityDeletionHandler` on `MemoryJobStore`. Erase requests race, replay their keys and crash
  around the commit, workers lose their leases, the identity provider fails, and an operator
  requeues failed jobs. It checks the product rows, the session fence and the operation's state
  after every choice. A second set of runs erases the subject again after a new login; the
  ErasureSaga model has no step for that, so those runs write no traces.
  `models/ErasureSaga/traces/sim_seed22.ndjson` and `sim_seed47.ndjson` are the traces of those
  seeds.
- `tests/sync_pull.rs`: a sync server over `MemorySyncStore` and a pulling client talk HTTP/1.1
  through a [turmoil](https://docs.rs/turmoil) network that partitions, holds and delays messages,
  while the server writes, deletes and erases rows. The client's cursor never moves back and its
  replica ends equal to the rows written. turmoil runs its own runtime, so this test uses
  `SeedPlan` and `SimFailure` but not `run_seed`.

See the [simulation guide](../../../docs/guide/simulation.md) for writing a simulation of your own.
