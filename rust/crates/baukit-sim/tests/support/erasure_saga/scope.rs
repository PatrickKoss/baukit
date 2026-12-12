//! What a run may do, and for how long.

use baukit_sim::SimConfig;

const BEYOND_STEPS: usize = 150;
const BEYOND_CRASH_PERCENT: u64 = 15;

/// Which steps a run takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Only steps the ErasureSaga model has.
    Model,
    /// Also the faults the model cannot express.
    Beyond,
    /// Like [`Self::Beyond`], but the operator requeues the job on the job store alone, which
    /// leaves the operation failed.
    JobRequeuedAlone,
}

/// A bug planted in the product's side of the contract, to prove that the invariants catch it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Planted {
    /// The product deletes its rows outside the unit of work, so a crash does not bring them back.
    DeleteRightAway,
    /// A product write skips the session fence.
    UnguardedWrite,
}

pub fn config() -> SimConfig {
    SimConfig::new("erasure_saga")
}

/// Runs beyond the model write no trace files, because the model rejects their steps.
pub fn untraced(scope: Scope) -> SimConfig {
    let traced = config();
    let (steps, crash_percent) = match scope {
        Scope::Model => (traced.steps, traced.crash_percent),
        Scope::Beyond | Scope::JobRequeuedAlone => (BEYOND_STEPS, BEYOND_CRASH_PERCENT),
    };
    SimConfig {
        trace_dir: None,
        steps,
        crash_percent,
        ..traced
    }
}
