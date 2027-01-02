# Changelog

All notable changes to `baukit-sim` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

## [0.53.0] - 2026-12-29

## [0.52.0] - 2026-12-25

## [0.51.4] - 2026-12-23

### Changed

- A second model in one `SimTrace` is `TextFault::Differs`. The error no longer holds the model's name.

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

## [0.51.0] - 2026-12-18

## [0.50.0] - 2026-12-17

## [0.49.3] - 2026-12-17

## [0.49.2] - 2026-12-16

## [0.49.1] - 2026-12-16

## [0.49.0] - 2026-12-15

## [0.48.0] - 2026-12-14

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

## [0.46.0] - 2026-12-14

## [0.45.0] - 2026-12-13

### Added

- The KeyRotation simulation runs the key rotation loop of `baukit-credential-vault` with two instances,
  paused writers and crashes.

## [0.44.0] - 2026-12-12

### Changed

- The ErasureSaga simulation runs `MemoryErasureService` and `IdentityDeletionHandler` instead of a
  model of the erase request. It adds concurrent erasures, key replays, crashes before and after the
  commit, lost provider answers, operator requeues, and a second erasure after a new login.

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

### Added

- `run_seed`, `run_seeds` and `run_env_seeds`: a seeded driver on a paused current-thread tokio runtime that
  steps, crashes or moves time for a `Simulation` and checks its invariants after every choice.
- `SeedPlan` with `BAUKIT_SIM_SEED` to replay one seed and `BAUKIT_SIM_SEEDS` to run more.
- `SimFailure`, whose message ends in `BAUKIT_SIM_SEED=<n>` for the failing seed.
- `SimTrace`: schema v1 NDJSON trace lines per seed, written to `BAUKIT_TRACE_DIR` with the
  `trace-validation` feature for `models/trace-check.sh`.
- `SimClock`, re-exported from `baukit-test`.
- Simulations of JobLease against `MemoryJobStore` and of SyncPull over HTTP on a turmoil network.
- An ErasureSaga simulation: the erase request, its inline attempt and three identity-deletion
  workers on `MemoryJobStore` with stalls, crashes, lease expiry and IdP failures. It checks that
  the saga only moves forward and completes only after every deleter finished, and its traces pass
  the ErasureSaga trace spec, which now maps `LeaseExpiry`.
