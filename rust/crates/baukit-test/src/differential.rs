//! Differential tests: one generated command stream against two implementations of a port.
//!
//! A fake that tests and simulations rely on is only as good as its match with the real
//! adapter. [`check_differential`] generates seeded command streams, each from a fresh generator
//! so no generator state carries from one seed to the next, applies every command to
//! a fresh left and right [`DifferentialSubject`], and compares their outputs step by step. On
//! the first difference it shrinks the stream to the shortest sequence that still diverges and
//! returns it, with both outputs per step, as a [`DifferentialError::Diverged`].
//!
//! Commands should name the things they act on by small indexes ("job 2", "owner 0") rather
//! than by generated ids, so that a shrunk sequence still means the same thing.
//!
//! ```
//! use baukit_test::{DifferentialConfig, DifferentialRng, DifferentialSubject, check_differential};
//!
//! #[derive(Default)]
//! struct Counter(i64);
//!
//! impl DifferentialSubject<i64> for Counter {
//!     type Output = i64;
//!
//!     async fn apply(&mut self, command: &i64) -> i64 {
//!         self.0 += command;
//!         self.0
//!     }
//! }
//!
//! # tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
//! let generate = |rng: &mut DifferentialRng| i64::try_from(rng.below(10)).unwrap_or(0);
//! let result = check_differential(
//!     DifferentialConfig::default(),
//!     || generate,
//!     async || Ok::<_, String>(Counter::default()),
//!     async || Ok::<_, String>(Counter::default()),
//! )
//! .await;
//! assert!(result.is_ok());
//! # });
//! ```

use std::{fmt, future::Future};

const DEFAULT_SEEDS: u64 = 16;
const DEFAULT_STEPS: usize = 40;
const MAX_SHRINK_RUNS: usize = 400;
const SPLITMIX_INCREMENT: u64 = 0x9E37_79B9_7F4A_7C15;
const SPLITMIX_MUL_A: u64 = 0xBF58_476D_1CE4_E5B9;
const SPLITMIX_MUL_B: u64 = 0x94D0_49BB_1331_11EB;

/// One implementation of a port under a differential test.
pub trait DifferentialSubject<C> {
    /// What one command observably returns. Map errors to a comparable kind first.
    type Output: PartialEq + fmt::Debug;

    /// Applies one command and returns what a caller of the port observes.
    fn apply(&mut self, command: &C) -> impl Future<Output = Self::Output>;
}

/// How many streams to generate and how long each is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DifferentialConfig {
    /// Seed of the first stream; stream `n` uses `first_seed + n`.
    pub first_seed: u64,
    /// Number of streams.
    pub seeds: u64,
    /// Commands per stream.
    pub steps: usize,
}

impl Default for DifferentialConfig {
    fn default() -> Self {
        Self {
            first_seed: 1,
            seeds: DEFAULT_SEEDS,
            steps: DEFAULT_STEPS,
        }
    }
}

/// Seeded splitmix64 source for command generators.
#[derive(Clone, Debug)]
pub struct DifferentialRng(u64);

impl DifferentialRng {
    /// Creates a source that yields the same numbers for the same seed.
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// The next 64 random bits.
    pub const fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(SPLITMIX_INCREMENT);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(SPLITMIX_MUL_A);
        z = (z ^ (z >> 27)).wrapping_mul(SPLITMIX_MUL_B);
        z ^ (z >> 31)
    }

    /// A number in `0..bound`, or zero when `bound` is zero.
    pub const fn below(&mut self, bound: u64) -> u64 {
        if bound == 0 {
            return 0;
        }
        self.next_u64() % bound
    }

    /// An index in `0..len`, or zero when `len` is zero.
    pub fn index(&mut self, len: usize) -> usize {
        let bound = u64::try_from(len).unwrap_or(u64::MAX);
        usize::try_from(self.below(bound)).unwrap_or(0)
    }

    /// True with probability `numerator / denominator`.
    pub const fn chance(&mut self, numerator: u64, denominator: u64) -> bool {
        self.below(denominator) < numerator
    }
}

/// One step of a diverging sequence.
#[derive(Clone, Debug, PartialEq)]
pub struct DivergentStep<C, O> {
    /// The command.
    pub command: C,
    /// What the left subject returned.
    pub left: O,
    /// What the right subject returned.
    pub right: O,
}

/// Why [`check_differential`] failed.
#[derive(Clone, Debug, PartialEq)]
pub enum DifferentialError<C, O> {
    /// A subject factory failed.
    Setup(String),
    /// The subjects returned different outputs.
    Diverged {
        /// Seed of the stream that first diverged.
        seed: u64,
        /// Length of that stream up to the first difference.
        original_len: usize,
        /// The shortest sequence found that still diverges; its last step differs.
        steps: Vec<DivergentStep<C, O>>,
    },
}

impl<C: fmt::Debug, O: fmt::Debug + PartialEq> fmt::Display for DifferentialError<C, O> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Setup(message) => write!(formatter, "differential setup failed: {message}"),
            Self::Diverged {
                seed,
                original_len,
                steps,
            } => {
                writeln!(
                    formatter,
                    "implementations diverged on seed {seed}; shrunk {original_len} steps to {}:",
                    steps.len()
                )?;
                for (index, step) in steps.iter().enumerate() {
                    writeln!(formatter, "  {index}: {:?}", step.command)?;
                    if step.left == step.right {
                        writeln!(formatter, "     both:  {:?}", step.left)?;
                    } else {
                        writeln!(formatter, "     left:  {:?}", step.left)?;
                        writeln!(formatter, "     right: {:?}", step.right)?;
                    }
                }
                Ok(())
            }
        }
    }
}

impl<C: fmt::Debug, O: fmt::Debug + PartialEq> std::error::Error for DifferentialError<C, O> {}

/// Panics with the shrunk sequence when [`check_differential`] fails.
pub async fn assert_differential<C, O, G, L, R, E>(
    config: DifferentialConfig,
    new_generator: impl FnMut() -> G,
    left: impl AsyncFnMut() -> Result<L, E>,
    right: impl AsyncFnMut() -> Result<R, E>,
) where
    C: Clone + fmt::Debug,
    O: PartialEq + fmt::Debug,
    G: FnMut(&mut DifferentialRng) -> C,
    L: DifferentialSubject<C, Output = O>,
    R: DifferentialSubject<C, Output = O>,
    E: fmt::Display,
{
    if let Err(error) = check_differential(config, new_generator, left, right).await {
        panic!("{error}");
    }
}

/// Runs `config.seeds` generated streams against fresh `left` and `right` subjects.
///
/// Each stream comes from a generator that `new_generator` returns for that seed alone, so
/// a generator may keep state (a next id, the ids it handed out) without leaking it into the
/// next seed. Each subject factory call must return a subject with empty state, because
/// shrinking replays candidate sequences from the start.
///
/// # Errors
///
/// [`DifferentialError::Setup`] when a factory fails, and [`DifferentialError::Diverged`]
/// with the shortest diverging sequence found.
pub async fn check_differential<C, O, G, L, R, E>(
    config: DifferentialConfig,
    mut new_generator: impl FnMut() -> G,
    mut left: impl AsyncFnMut() -> Result<L, E>,
    mut right: impl AsyncFnMut() -> Result<R, E>,
) -> Result<(), DifferentialError<C, O>>
where
    C: Clone + fmt::Debug,
    O: PartialEq + fmt::Debug,
    G: FnMut(&mut DifferentialRng) -> C,
    L: DifferentialSubject<C, Output = O>,
    R: DifferentialSubject<C, Output = O>,
    E: fmt::Display,
{
    for offset in 0..config.seeds {
        let seed = config.first_seed.wrapping_add(offset);
        let mut rng = DifferentialRng::new(seed);
        let mut generate = new_generator();
        let stream: Vec<C> = (0..config.steps).map(|_| generate(&mut rng)).collect();
        let Some(steps) = replay(&stream, &mut left, &mut right).await? else {
            continue;
        };
        let original_len = steps.len();
        let steps = shrink(steps, &mut left, &mut right).await?;
        return Err(DifferentialError::Diverged {
            seed,
            original_len,
            steps,
        });
    }
    Ok(())
}

/// Replays `commands` on fresh subjects. `Some` holds the steps up to the first difference.
async fn replay<C, O, L, R, E>(
    commands: &[C],
    left: &mut impl AsyncFnMut() -> Result<L, E>,
    right: &mut impl AsyncFnMut() -> Result<R, E>,
) -> Result<Option<Vec<DivergentStep<C, O>>>, DifferentialError<C, O>>
where
    C: Clone,
    O: PartialEq,
    L: DifferentialSubject<C, Output = O>,
    R: DifferentialSubject<C, Output = O>,
    E: fmt::Display,
{
    let mut left = left().await.map_err(setup_error)?;
    let mut right = right().await.map_err(setup_error)?;
    let mut steps = Vec::with_capacity(commands.len());
    for command in commands {
        let step = DivergentStep {
            command: command.clone(),
            left: left.apply(command).await,
            right: right.apply(command).await,
        };
        let diverged = step.left != step.right;
        steps.push(step);
        if diverged {
            return Ok(Some(steps));
        }
    }
    Ok(None)
}

/// Drops one command at a time while the rest still diverges, until no single removal does.
async fn shrink<C, O, L, R, E>(
    mut steps: Vec<DivergentStep<C, O>>,
    left: &mut impl AsyncFnMut() -> Result<L, E>,
    right: &mut impl AsyncFnMut() -> Result<R, E>,
) -> Result<Vec<DivergentStep<C, O>>, DifferentialError<C, O>>
where
    C: Clone,
    O: PartialEq,
    L: DifferentialSubject<C, Output = O>,
    R: DifferentialSubject<C, Output = O>,
    E: fmt::Display,
{
    let mut runs = 0;
    let mut removed = 0;
    while removed < steps.len() && runs < MAX_SHRINK_RUNS {
        runs += 1;
        let candidate: Vec<C> = steps
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != removed)
            .map(|(_, step)| step.command.clone())
            .collect();
        match replay(&candidate, left, right).await? {
            Some(shorter) => steps = shorter,
            None => removed += 1,
        }
    }
    Ok(steps)
}

fn setup_error<C, O>(error: impl fmt::Display) -> DifferentialError<C, O> {
    DifferentialError::Setup(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Sum(i64);

    impl DifferentialSubject<i64> for Sum {
        type Output = i64;

        async fn apply(&mut self, command: &i64) -> i64 {
            self.0 += command;
            self.0
        }
    }

    /// Adds like [`Sum`] but drops every 7 once the total passed 20.
    #[derive(Default)]
    struct SumDroppingLateSevens(i64);

    impl DifferentialSubject<i64> for SumDroppingLateSevens {
        type Output = i64;

        async fn apply(&mut self, command: &i64) -> i64 {
            if !(*command == 7 && self.0 > 20) {
                self.0 += command;
            }
            self.0
        }
    }

    fn digits(rng: &mut DifferentialRng) -> i64 {
        i64::try_from(rng.below(10)).unwrap_or(0)
    }

    #[tokio::test]
    async fn equal_implementations_pass() {
        let result = check_differential(
            DifferentialConfig::default(),
            || digits,
            async || Ok::<_, String>(Sum::default()),
            async || Ok::<_, String>(Sum::default()),
        )
        .await;
        assert_eq!(result, Ok(()));
    }

    #[tokio::test]
    async fn a_divergence_shrinks_to_a_minimal_sequence() {
        let result = check_differential(
            DifferentialConfig::default(),
            || digits,
            async || Ok::<_, String>(Sum::default()),
            async || Ok::<_, String>(SumDroppingLateSevens::default()),
        )
        .await;
        let Err(DifferentialError::Diverged {
            steps,
            original_len,
            ..
        }) = result
        else {
            panic!("expected a divergence, got {result:?}");
        };
        let commands: Vec<i64> = steps.iter().map(|step| step.command).collect();
        let Some((last, before)) = commands.split_last() else {
            panic!("a divergence has at least one step");
        };
        assert_eq!(*last, 7);
        assert!(before.iter().sum::<i64>() > 20, "{commands:?}");
        assert!(!before.contains(&0), "zeros never matter: {commands:?}");
        assert!(
            commands.len() <= 6 && commands.len() < original_len,
            "{commands:?}"
        );
    }

    #[tokio::test]
    async fn a_failing_factory_is_a_setup_error() {
        let result = check_differential(
            DifferentialConfig::default(),
            || digits,
            async || Err::<Sum, _>("no database"),
            async || Ok::<_, &str>(Sum::default()),
        )
        .await;
        assert_eq!(
            result,
            Err(DifferentialError::Setup("no database".to_owned()))
        );
    }

    /// Adds like [`Sum`] but answers -1 to a 0 that opens the stream.
    #[derive(Default)]
    struct SumIgnoringOpeningZero(Option<i64>);

    impl DifferentialSubject<i64> for SumIgnoringOpeningZero {
        type Output = i64;

        async fn apply(&mut self, command: &i64) -> i64 {
            let total = match self.0 {
                None if *command == 0 => -1,
                None => *command,
                Some(total) => total + command,
            };
            self.0 = Some(total);
            total
        }
    }

    enum Either {
        Correct(Sum),
        Planted(SumIgnoringOpeningZero),
    }

    impl DifferentialSubject<i64> for Either {
        type Output = i64;

        async fn apply(&mut self, command: &i64) -> i64 {
            match self {
                Self::Correct(subject) => subject.apply(command).await,
                Self::Planted(subject) => subject.apply(command).await,
            }
        }
    }

    #[tokio::test]
    async fn every_seed_starts_from_a_fresh_generator() {
        let mut right_runs = 0_u32;
        let counting = || {
            let mut next = 0_i64;
            move |_: &mut DifferentialRng| {
                let command = next;
                next += 1;
                command
            }
        };
        let result = check_differential(
            DifferentialConfig {
                first_seed: 1,
                seeds: 2,
                steps: 3,
            },
            counting,
            async || Ok::<_, String>(Sum::default()),
            async || {
                right_runs += 1;
                Ok::<_, String>(if right_runs == 1 {
                    Either::Correct(Sum::default())
                } else {
                    Either::Planted(SumIgnoringOpeningZero::default())
                })
            },
        )
        .await;
        let Err(DifferentialError::Diverged { seed, steps, .. }) = result else {
            panic!("a leaked generator hides the planted bug: {result:?}");
        };
        assert_eq!(seed, 2);
        assert_eq!(steps.first().map(|step| step.command), Some(0));
    }

    #[test]
    fn the_same_seed_yields_the_same_numbers() {
        let mut first = DifferentialRng::new(9);
        let mut second = DifferentialRng::new(9);
        for _ in 0..8 {
            assert_eq!(first.next_u64(), second.next_u64());
        }
        assert_eq!(DifferentialRng::new(1).below(0), 0);
    }
}
