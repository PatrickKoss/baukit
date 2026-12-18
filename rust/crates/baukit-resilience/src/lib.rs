//! Framework-free resilience building blocks.
//!
//! - [`clock`]: the [`Clock`] port and [`SystemClock`] from `baukit-core`.
//! - [`backoff`]: [`Backoff`] with full or decorrelated jitter.
//! - [`breaker`]: the [`CircuitBreaker`] state machine and its policy.
//! - [`breaker_set`]: [`BreakerSet`], one breaker per key under a shared policy.
//! - [`deadline`]: [`Deadline`], a fixed point in time that caps timeouts, and
//!   with the `task-deadline` feature a task-local current deadline.
//! - `startup` (feature `startup`): `retry_within` and `retry_within_reporting`, bounded connect retries at startup.
//! - [`stale`]: [`StaleCache`], a single-flight cache that serves stale values on error.
//!
//! Every time-dependent decision takes `now` from a [`Clock`] and every random
//! decision takes a fraction in `[0, 1)` from a [`Rng`], so the logic
//! can be replayed from the vectors in `fixtures/resilience`.

pub mod backoff;
pub mod breaker;
pub mod breaker_set;
pub mod clock;
pub mod deadline;
pub mod jitter;
mod millis;
pub mod stale;
#[cfg(feature = "startup")]
pub mod startup;

pub use backoff::{Backoff, BackoffStrategy};
pub use breaker::{
    Admission, BreakerMachine, BreakerPolicy, BreakerState, CircuitBreaker, Outcome, Permit,
    PermitKind,
};
pub use breaker_set::{BreakerSet, DEFAULT_MAX_KEYS};
#[cfg(feature = "test-support")]
pub use clock::ManualClock;
pub use clock::{Clock, SystemClock};
pub use deadline::Deadline;
pub use jitter::{Rng, SplitMixRng};
pub use stale::{CacheRead, Freshness, StaleCache, StaleCacheError, StalePolicy};
