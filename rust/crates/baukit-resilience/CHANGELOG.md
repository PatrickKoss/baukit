# Changelog

All notable changes to `baukit-resilience` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

### Changed

- `StaleCache` docs state what waiting callers get when a fetch fails: with `failure_cooldown` they get `StaleCacheError::CoolingDown`, without it they fetch one after another, and if the fetching caller is dropped a waiting caller fetches.

## [0.54.0] - 2026-12-31

## [0.53.0] - 2026-12-29

### Changed

- `ErrorChain` shows a database error as its SQLSTATE, table and constraint, without values of a row, when the feature `sqlx-postgres` of `baukit-core` is on. It prints a repeated text of a source once.

## [0.52.0] - 2026-12-25

## [0.51.4] - 2026-12-23

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

## [0.51.0] - 2026-12-18

- `RetryAttempt` carries `elapsed`, and `RetryAttempt::within_grace` tells whether an attempt failed inside `STARTUP_GRACE` (2 s). New `retry_within_reporting` also calls `on_connected` with a `StartupConnected` when a success needed retries. Breaking only for code that builds a `RetryAttempt` by hand.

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

- Breaking: `StartupError::BudgetExhausted` holds its `first` error as `Option<Box<E>>` instead of `Option<E>`, so the error stays small enough to return by value. See `docs/migrations/startup-budget-and-postgres-timeouts.md`.

## [0.44.0] - 2026-12-12

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

- Breaking: `Clock` and `SystemClock` are re-exports of `baukit-core`. `Clock::now()` returns a `Timestamp`; the monotonic reading is `instant()`. `JitterSource` and `SplitMixJitter` are replaced by `baukit_core::rng::{Rng, SplitMixRng}`. See `docs/migrations/clock-and-rng-ports.md`.

## [0.42.0] - 2026-12-11

### Added

- `startup::ErrorChain` and `RetryAttempt::error_chain` display an error with every source below it.

### Changed

- Breaking: `StartupError::BudgetExhausted` has a `first` field with the error of the first attempt
  when more than one attempt ran, and its `Display` appends it. Code that builds the variant or
  destructures it without `..` must add the field.

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

## [0.37.0] - 2026-12-03

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

- Breaking: `CircuitBreaker<C = SystemClock, J = SplitMixJitter>`, `BreakerSet<K, C, J>` and `StaleCache<T, C = SystemClock>` take the clock and jitter as type parameters. `with_parts` and `with_clock` take them by value instead of `Arc<dyn Clock>` and `Box<dyn JitterSource>`. `Backoff::next_delay` takes `&mut J` for any `J: JitterSource + ?Sized`. See `docs/migrations/generic-ports.md`.
- `Clock` is implemented for `Arc<C>`, and `JitterSource` for `Box<J>` and `&mut J`.

## [0.33.0] - 2026-11-28

## [0.32.0] - 2026-11-27

- The `startup` feature adds `startup::retry_within`, which retries transient errors within a startup budget with full jitter from 250 ms to 5 s, plus `StartupError` and `RetryAttempt`. Callers log retries from the `on_retry` callback, so the crate still does no I/O.
- The `task-deadline` feature adds `deadline::scope` and `deadline::current`, a tokio task-local that carries the current deadline.
- New crate: `Clock`, `Backoff`, `CircuitBreaker`, `BreakerSet`, `Deadline` and `StaleCache`.
