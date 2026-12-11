//! Seeded deterministic simulation for Baukit services.
//!
//! A [`Simulation`] names its actors, runs one step of an actor, crashes one, and checks its
//! invariants. [`run_seed`] drives it on a fresh paused current-thread tokio runtime: for every
//! choice it steps an actor, crashes one or moves time, using only the seed's
//! [`SplitMixRng`](baukit_core::rng::SplitMixRng), then calls [`Simulation::check`]. A seed
//! therefore replays the same choices, times and trace bytes.
//!
//! A failing seed comes back as a [`SimFailure`] whose message ends in
//! `BAUKIT_SIM_SEED=<n>`. Setting that variable makes [`run_env_seeds`] run only that seed.
//! `BAUKIT_SIM_SEEDS=<count>` raises the number of seeds, as `make sim-long` does.
//!
//! Each seed records NDJSON trace events ([`SimContext::record`]). With the `trace-validation`
//! feature and `BAUKIT_TRACE_DIR` set, the first [`SimConfig::trace_files`] seeds and any
//! failing seed write `<dir>/<model>/<test>-<seed>.ndjson` for `models/trace-check.sh`.
//!
//! ```
//! use baukit_sim::{SimConfig, SimContext, Simulation, Violation, ensure, run_seed};
//!
//! #[derive(Default)]
//! struct Counters(Vec<u64>);
//!
//! impl Simulation for Counters {
//!     fn actors(&self) -> usize {
//!         2
//!     }
//!
//!     async fn setup(&mut self, _: &mut SimContext) -> Result<(), Violation> {
//!         self.0 = vec![0; 2];
//!         Ok(())
//!     }
//!
//!     async fn step(&mut self, actor: usize, _: &mut SimContext) -> Result<(), Violation> {
//!         if let Some(count) = self.0.get_mut(actor) {
//!             *count += 1;
//!         }
//!         Ok(())
//!     }
//!
//!     async fn crash(&mut self, _: usize, _: &mut SimContext) -> Result<(), Violation> {
//!         Ok(())
//!     }
//!
//!     async fn check(&mut self, _: &SimContext) -> Result<(), Violation> {
//!         ensure(self.0.iter().sum::<u64>() <= 60, || format!("{:?}", self.0))
//!     }
//! }
//!
//! let trace = run_seed(&SimConfig::new("counters"), 7, |_| Counters::default());
//! assert!(trace.is_ok());
//! ```

mod driver;
mod seed;
mod trace;

pub use baukit_test::SimClock;
pub use driver::{
    Choice, SimConfig, SimContext, SimError, SimFailure, Simulation, Violation, ensure,
    run_env_seeds, run_seed, run_seeds,
};
pub use seed::{SEED_ENV, SEEDS_ENV, SeedPlan, SeedPlanError};
pub use trace::SimTrace;
