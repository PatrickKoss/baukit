use std::{fmt, future::Future, path::PathBuf, time::Duration};

use baukit_core::rng::{Rng, SplitMixRng};
use baukit_test::SimClock;
use baukit_trace::TraceRecord;

use crate::{
    seed::{SEED_ENV, SeedPlan, SeedPlanError},
    trace::SimTrace,
};

const PERCENT: u64 = 100;
const DEFAULT_STEPS: usize = 60;
const DEFAULT_CRASH_PERCENT: u64 = 5;
const DEFAULT_JUMP_PERCENT: u64 = 20;
const DEFAULT_MAX_TICK: Duration = Duration::from_secs(5);
const DEFAULT_LONG_JUMP: Duration = Duration::from_secs(60);
const DEFAULT_TRACE_FILES: u64 = 8;
const RECENT_CHOICES: usize = 12;

/// An invariant or protocol rule the simulation broke.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Violation(String);

impl Violation {
    /// A violation described by `message`.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// The description.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Violation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for Violation {}

/// Returns a [`Violation`] with `message` unless `holds`.
///
/// # Errors
/// The violation, when `holds` is false.
pub fn ensure(holds: bool, message: impl FnOnce() -> String) -> Result<(), Violation> {
    if holds {
        Ok(())
    } else {
        Err(Violation::new(message()))
    }
}

/// What the driver does next.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Choice {
    /// Runs one step of an actor.
    Step(usize),
    /// Crashes an actor: it loses what it held in memory.
    Crash(usize),
    /// Moves time forward.
    Jump(Duration),
}

/// The seed's randomness, clock and trace, handed to every call of a [`Simulation`].
#[derive(Debug)]
pub struct SimContext {
    seed: u64,
    rng: SplitMixRng,
    clock: SimClock,
    trace: SimTrace,
}

impl SimContext {
    fn new(seed: u64) -> Self {
        Self {
            seed,
            rng: SplitMixRng::with_seed(seed),
            clock: SimClock::from_seed(seed),
            trace: SimTrace::new(),
        }
    }

    /// The seed this run replays.
    #[must_use]
    pub const fn seed(&self) -> u64 {
        self.seed
    }

    /// The clock that follows paused tokio time. Give it to the code under test.
    #[must_use]
    pub const fn clock(&self) -> SimClock {
        self.clock
    }

    /// A number in `0..bound`, or zero when `bound` is zero.
    pub fn below(&mut self, bound: u64) -> u64 {
        below(&mut self.rng, bound)
    }

    /// An index in `0..len`, or zero when `len` is zero.
    pub fn index(&mut self, len: usize) -> usize {
        let bound = u64::try_from(len).unwrap_or(u64::MAX);
        usize::try_from(self.below(bound)).unwrap_or(0)
    }

    /// True `percent` times in a hundred.
    pub fn chance(&mut self, percent: u64) -> bool {
        self.below(PERCENT) < percent
    }

    /// The next 64 random bits, for ids and payloads.
    pub fn next_u64(&mut self) -> u64 {
        self.rng.next_u64()
    }

    /// Appends one event to the seed's trace.
    ///
    /// # Errors
    /// A [`Violation`] when the record cannot be encoded.
    pub fn record(&mut self, record: &TraceRecord) -> Result<(), Violation> {
        self.trace
            .record(record)
            .map_err(|error| Violation::new(format!("trace line: {error}")))
    }
}

fn below(rng: &mut SplitMixRng, bound: u64) -> u64 {
    if bound == 0 {
        return 0;
    }
    rng.next_u64() % bound
}

/// A system under simulation: actors the driver steps and crashes, and invariants it checks
/// after every choice.
///
/// Every method runs on a paused current-thread tokio runtime, so a sleep returns at once and
/// moves [`SimContext::clock`].
pub trait Simulation {
    /// Number of actors. The driver picks one in `0..actors()` for every step and crash.
    fn actors(&self) -> usize;

    /// Prepares the system before the first choice: seed data, open stores.
    fn setup(&mut self, context: &mut SimContext) -> impl Future<Output = Result<(), Violation>>;

    /// Runs one step of `actor`. A broken protocol rule is a [`Violation`].
    fn step(
        &mut self,
        actor: usize,
        context: &mut SimContext,
    ) -> impl Future<Output = Result<(), Violation>>;

    /// Drops what `actor` holds in memory, as a process restart would.
    fn crash(
        &mut self,
        actor: usize,
        context: &mut SimContext,
    ) -> impl Future<Output = Result<(), Violation>>;

    /// Checks the invariants. The driver calls it after every choice; it may remember what it
    /// saw, to compare with the next check.
    fn check(&mut self, context: &SimContext) -> impl Future<Output = Result<(), Violation>>;
}

/// How the driver picks its choices.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SimConfig {
    /// Test name, used in trace file names.
    pub test: String,
    /// Choices per seed.
    pub steps: usize,
    /// Share of choices, in percent, that crash an actor.
    pub crash_percent: u64,
    /// Share of choices, in percent, that move time. Half are ticks up to `max_tick`, half
    /// jump by `long_jump` plus up to `long_jump` more, which expires leases shorter than it.
    pub jump_percent: u64,
    /// Longest short tick.
    pub max_tick: Duration,
    /// Shortest long jump.
    pub long_jump: Duration,
    /// Directory for trace files. Only seeds among the first `trace_files` are written.
    pub trace_dir: Option<PathBuf>,
    /// How many leading seeds write a trace file.
    pub trace_files: u64,
}

impl SimConfig {
    /// Defaults for `test`, with the trace directory from `BAUKIT_TRACE_DIR` when the
    /// `trace-validation` feature is on.
    #[must_use]
    pub fn new(test: impl Into<String>) -> Self {
        Self {
            test: test.into(),
            steps: DEFAULT_STEPS,
            crash_percent: DEFAULT_CRASH_PERCENT,
            jump_percent: DEFAULT_JUMP_PERCENT,
            max_tick: DEFAULT_MAX_TICK,
            long_jump: DEFAULT_LONG_JUMP,
            trace_dir: trace_dir_from_env(),
            trace_files: DEFAULT_TRACE_FILES,
        }
    }

    fn choose(&self, actors: usize, context: &mut SimContext) -> Choice {
        let roll = context.below(PERCENT);
        if roll < self.crash_percent {
            return Choice::Crash(context.index(actors));
        }
        if roll < self.crash_percent.saturating_add(self.jump_percent) {
            return Choice::Jump(self.jump(context));
        }
        Choice::Step(context.index(actors))
    }

    fn jump(&self, context: &mut SimContext) -> Duration {
        if context.chance(PERCENT / 2) {
            let millis = u64::try_from(self.max_tick.as_millis()).unwrap_or(u64::MAX);
            return Duration::from_millis(context.below(millis).saturating_add(1));
        }
        let millis = u64::try_from(self.long_jump.as_millis()).unwrap_or(u64::MAX);
        self.long_jump
            .saturating_add(Duration::from_millis(context.below(millis)))
    }
}

#[cfg(feature = "trace-validation")]
fn trace_dir_from_env() -> Option<PathBuf> {
    std::env::var_os(baukit_trace::TRACE_DIR_ENV)
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
}

#[cfg(not(feature = "trace-validation"))]
const fn trace_dir_from_env() -> Option<PathBuf> {
    None
}

/// A seed that broke the simulation. Its `Display` ends in `BAUKIT_SIM_SEED=<n>`, which
/// replays it. `Debug` prints the same text and leaves the trace out.
#[derive(Clone, Eq, PartialEq)]
pub struct SimFailure {
    /// The failing seed.
    pub seed: u64,
    /// Choices made before the failure, counting setup as zero.
    pub step: usize,
    /// What broke.
    pub violation: Violation,
    /// The last choices before the failure, oldest first.
    pub recent: Vec<Choice>,
    /// The trace up to the failure.
    pub trace: SimTrace,
}

impl fmt::Display for SimFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            formatter,
            "simulation failed at step {}: {}",
            self.step, self.violation
        )?;
        writeln!(formatter, "last choices: {:?}", self.recent)?;
        write!(formatter, "reproduce with {SEED_ENV}={}", self.seed)
    }
}

impl fmt::Debug for SimFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl std::error::Error for SimFailure {}

/// Runs one seed on a fresh paused current-thread runtime and returns its trace.
///
/// `build` creates the system once the runtime and clock exist.
///
/// # Errors
/// A [`SimFailure`] naming the seed when a step or a check reports a [`Violation`], or the
/// runtime cannot start.
pub fn run_seed<S: Simulation>(
    config: &SimConfig,
    seed: u64,
    build: impl FnOnce(&SimContext) -> S,
) -> Result<SimTrace, SimFailure> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .map_err(|error| SimFailure {
            seed,
            step: 0,
            violation: Violation::new(format!("tokio runtime: {error}")),
            recent: Vec::new(),
            trace: SimTrace::new(),
        })?;
    let result = runtime.block_on(drive(config, seed, build));
    write_trace(config, seed, result)
}

async fn drive<S: Simulation>(
    config: &SimConfig,
    seed: u64,
    build: impl FnOnce(&SimContext) -> S,
) -> Result<SimTrace, SimFailure> {
    let mut context = SimContext::new(seed);
    let mut system = build(&context);
    let mut recent = Vec::with_capacity(RECENT_CHOICES);
    let fail =
        |step: usize, violation: Violation, recent: &[Choice], context: &SimContext| SimFailure {
            seed,
            step,
            violation,
            recent: recent.to_vec(),
            trace: context.trace.clone(),
        };
    if let Err(violation) = system.setup(&mut context).await {
        return Err(fail(0, violation, &recent, &context));
    }
    for step in 1..=config.steps {
        let choice = config.choose(system.actors(), &mut context);
        if recent.len() == RECENT_CHOICES {
            recent.remove(0);
        }
        recent.push(choice);
        let outcome = match choice {
            Choice::Step(actor) => system.step(actor, &mut context).await,
            Choice::Crash(actor) => system.crash(actor, &mut context).await,
            Choice::Jump(by) => {
                tokio::time::advance(by).await;
                Ok(())
            }
        };
        if let Err(violation) = outcome {
            return Err(fail(step, violation, &recent, &context));
        }
        if let Err(violation) = system.check(&context).await {
            return Err(fail(step, violation, &recent, &context));
        }
    }
    Ok(context.trace)
}

fn write_trace(
    config: &SimConfig,
    seed: u64,
    result: Result<SimTrace, SimFailure>,
) -> Result<SimTrace, SimFailure> {
    let Some(dir) = &config.trace_dir else {
        return result;
    };
    let trace = match &result {
        Ok(trace) => trace,
        Err(failure) => &failure.trace,
    };
    let leading = seed > 0 && seed <= config.trace_files;
    if !leading && result.is_ok() {
        return result;
    }
    match trace.write_to(dir, &config.test, seed) {
        Ok(_) => result,
        Err(error) => Err(SimFailure {
            seed,
            step: 0,
            violation: Violation::new(format!("trace file not written: {error}")),
            recent: Vec::new(),
            trace: trace.clone(),
        }),
    }
}

/// Runs every seed of `plan` and stops at the first failure.
///
/// # Errors
/// The first [`SimFailure`].
pub fn run_seeds<S: Simulation>(
    config: &SimConfig,
    plan: SeedPlan,
    mut build: impl FnMut(&SimContext) -> S,
) -> Result<u64, SimFailure> {
    let mut passed = 0_u64;
    for seed in plan.seeds() {
        run_seed(config, seed, &mut build)?;
        passed = passed.saturating_add(1);
    }
    Ok(passed)
}

/// Why [`run_env_seeds`] failed. `Debug` prints the same text as `Display`, so a test that
/// returns this error shows the `BAUKIT_SIM_SEED=<n>` line.
pub enum SimError {
    /// `BAUKIT_SIM_SEED` or `BAUKIT_SIM_SEEDS` does not parse.
    Seeds(SeedPlanError),
    /// A seed broke the simulation.
    Failed(Box<SimFailure>),
}

impl fmt::Display for SimError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Seeds(error) => error.fmt(formatter),
            Self::Failed(failure) => failure.fmt(formatter),
        }
    }
}

impl fmt::Debug for SimError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl std::error::Error for SimError {}

/// Runs the seeds [`SeedPlan::from_env`] selects: `default_count` of them unless
/// `BAUKIT_SIM_SEED` or `BAUKIT_SIM_SEEDS` says otherwise.
///
/// # Errors
/// [`SimError::Failed`] for the first failing seed, whose message ends in
/// `BAUKIT_SIM_SEED=<n>`, or [`SimError::Seeds`] when the seed variables do not parse.
pub fn run_env_seeds<S: Simulation>(
    config: &SimConfig,
    default_count: u64,
    build: impl FnMut(&SimContext) -> S,
) -> Result<u64, SimError> {
    let plan = SeedPlan::from_env(default_count).map_err(SimError::Seeds)?;
    run_seeds(config, plan, build).map_err(|failure| SimError::Failed(Box::new(failure)))
}
