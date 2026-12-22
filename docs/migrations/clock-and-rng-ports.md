# Clock and randomness ports

`baukit-core` now owns one `Clock` port and two randomness ports. Every Baukit crate that read the
time or drew random numbers takes them instead, so a test can move time with tokio's paused clock
and repeat a random sequence from a seed.

## What changed

- `baukit_core::clock::Clock` has `now()` (wall time, `jiff::Timestamp`) and `instant()` (monotonic
  time). `SystemClock` is the production adapter. It replaces `baukit_resilience::Clock`,
  `baukit_auth::browser_session::Clock`, `baukit_ratelimit::BudgetClock` and
  `baukit_suite::platform::PlatformClock`.
- `baukit_core::rng::Rng` replaces `baukit_resilience::JitterSource`, and `SplitMixRng` replaces
  `SplitMixJitter`. An `Rng` implements `next_u64`; `next_fraction` has a default.
- `baukit_core::rng::SecretRng` draws tokens and link secrets. `OsSecretRng` is the only adapter in
  production crates.
- `baukit_test::SimClock` and, behind the `test-support` feature, `baukit_test::SeededSecretRng`
  are the test adapters.
- Lease, expiry, purge and schedule queries bind the clock's time instead of SQL `now()`. Audit
  columns keep `now()`.

## What to change

1. Rename imports.

   | Before | After |
   |---|---|
   | `baukit_resilience::{Clock, SystemClock}` | unchanged names, or `baukit_core::clock::{Clock, SystemClock}` |
   | `baukit_resilience::{JitterSource, SplitMixJitter}` | `baukit_core::rng::{Rng, SplitMixRng}` (also re-exported from `baukit_resilience`) |
   | `baukit_ratelimit::{BudgetClock, SystemBudgetClock}` | `baukit_core::clock::{Clock, SystemClock}` |
   | `baukit_suite::platform::{PlatformClock, SystemPlatformClock}` | `baukit_core::clock::{Clock, SystemClock}` |

2. Port your own clock implementations. The old resilience `now()` returned an `Instant`; that
   reading is now `instant()`, and `now()` returns a `Timestamp`. Implement both. A fake that only
   needs wall time can return `std::time::Instant::now()` from `instant()`, but `SimClock` usually
   replaces it.

3. Port your own jitter sources. `JitterSource::next_fraction` becomes `Rng::next_u64`. Return
   uniform bits; the default `next_fraction` maps them to `[0, 1)`.

4. Implementors of `baukit_suite::services::SuitePorts` add `type Clock` and `type SecretRng`, and
   `SuiteDependencies` literals add `clock` and `secret_rng`. `PostgresSuitePorts` uses
   `SystemClock` and `OsSecretRng`.

5. Pick up the new `with_clock` builders where a test drove time by hand: `ApiTokenService`,
   `WorkerRunner`, `AuditMaintenanceJob`, `PostgresErasureStore`, `OAuthStateService` and
   `PostgresSuiteEventOutbox`. `OAuthStateService::with_secret_rng` swaps its token source.
   `ErasureService` and the data-subject store read the clock of their `PostgresErasureStore`.
   Every new type parameter defaults to the production adapter, so code that names the types
   without it does not change.

6. Jobs built outside the runner: `NewJob::new` and `PostgresJobStore::requeue_failed` still read
   the system clock. Use `NewJob::new_at` and `requeue_failed_at` to pass a clock's time.

7. Read time and randomness through the ports. `baukit check patterns` fails on `SystemTime::now`,
   `std::time::Instant::now`, `Utc::now`, `Timestamp::now`, `thread_rng` and `rand::rng` outside
   adapter crates and modules (`adapters/`, the `-api`, `-bin`, `-postgres`, `-worker` and `-mcp`
   crates) and tests (`rust-ambient-time-rng`). `tokio::time::Instant` stays allowed, because it
   follows paused test time. Use it, or the `Clock` port, for metric durations too: the rule
   flags `std::time::Instant::now` there as well. A product crate that is an adapter, such as a
   bank or protocol client, goes under `[patterns.adapter-crates]` in `baukit-check.toml` with the
   reason. Before 0.52.0 `adapter-crates` was a list without reasons under `[patterns]`. The
   rule scans only `backend/crates/`, so fake servers elsewhere need no change.

## Generated products

The `<app>-ports` crate re-exports `Clock`, `Rng`, `SecretRng` and `SecretRngError`.
`ItemService<R, C, S>` takes a clock and a secret generator and builds item ids from them, so
`ItemService::new` takes `(repository, clock, secret_rng)`. `ApiPorts` gains `type Clock` and
`type SecretRng`, and `ApiItemService<P>` names the service a port bundle runs. `ProductPorts` and
the PostgreSQL tests pass `SystemClock` and `OsSecretRng`; the in-memory tests build the service
with `sim_item_service` from `backend/tests/support/ports.rs`, on `SimClock` and
`SeededSecretRng`. `ItemService::get` checks `always!(item.owner_id == owner_id, ...)`, and the
composed tests' `send` calls `baukit_test::assertions::check()` after each request.

## Tests

```rust,ignore
#[tokio::test(start_paused = true)]
async fn expires_after_the_ttl() {
    let service = OAuthStateService::new(store).with_clock(baukit_test::SimClock::from_seed(11));
    let started = service.start(input).await?;
    tokio::time::advance(Duration::from_secs(601)).await;
    assert!(matches!(service.complete(&started.state, &started.binding).await, Err(OAuthStateError::Expired)));
}
```

Add `baukit-test = { ..., features = ["test-support"] }` only under `[dev-dependencies]` when a test
needs `SeededSecretRng`.
