//! Differential tests between Rust kernels and their TypeScript twins.
//!
//! Each [`Twin`] generates seeded random cases, computes what the Rust kernel returns for them,
//! and hands the inputs to `replay.mjs`, which runs them through the built TypeScript package.
//! The first case whose outputs differ is shrunk, as in `baukit_test::check_differential`, and
//! written as a regression fixture in the twin's existing vector format, so both test suites
//! replay it from then on.

pub mod erasure;
pub mod hlc;
pub mod pull;

use std::{
    fmt, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use baukit_test::DifferentialRng;
use serde_json::{Value, json};

const MAX_SHRINK_ROUNDS: usize = 200;
const REPLAYER: &str = "scripts/twin-diff/replay.mjs";

/// A Rust kernel and its TypeScript twin.
pub trait Twin {
    /// One random input.
    type Case: Clone + fmt::Debug;

    /// Name the replayer dispatches on, also the prefix of regression fixture files.
    const NAME: &'static str;
    /// Directory of the twin's regression fixtures, relative to the repository root.
    const REGRESSIONS: &'static str;

    /// A random case.
    fn generate(rng: &mut DifferentialRng) -> Self::Case;
    /// The case as the replayer reads it.
    fn input(case: &Self::Case) -> Value;
    /// What the Rust kernel returns for the case, in the replayer's output shape.
    fn expected(case: &Self::Case) -> Value;
    /// Smaller cases to try while shrinking a divergence.
    fn shrink(case: &Self::Case) -> Vec<Self::Case>;
    /// A vector document in the twin's existing fixture format that holds one case.
    fn document(case: &Self::Case, name: &str) -> Value;
    /// The cases of a vector document with the output each one records.
    ///
    /// # Errors
    ///
    /// Returns a message when the document does not have the vector format.
    fn cases(document: &Value) -> Result<Vec<(Self::Case, Value)>, String>;
}

/// Why a run did not pass.
#[derive(Debug)]
pub enum TwinDiffError {
    /// The replayer or a fixture could not be read or written.
    Io(String),
    /// A stored vector no longer matches one side.
    Regression {
        /// Fixture file.
        path: PathBuf,
        /// Case name and both outputs.
        detail: String,
    },
    /// Random inputs made the two sides disagree.
    Diverged(Box<Divergence>),
}

/// A shrunk case on which Rust and TypeScript disagree.
#[derive(Debug)]
pub struct Divergence {
    /// Twin name.
    pub twin: &'static str,
    /// Seed of the run.
    pub seed: u64,
    /// The shrunk case.
    pub case: String,
    /// Rust output.
    pub rust: Value,
    /// TypeScript output.
    pub typescript: Value,
    /// The regression fixture written for the case.
    pub fixture: PathBuf,
}

impl fmt::Display for TwinDiffError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => write!(formatter, "twin-diff: {message}"),
            Self::Regression { path, detail } => {
                write!(
                    formatter,
                    "twin-diff: {} no longer holds: {detail}",
                    path.display()
                )
            }
            Self::Diverged(divergence) => write!(
                formatter,
                "twin-diff: {} diverged on seed {}\n  case: {}\n  rust: {}\n  typescript: {}\n  wrote {}",
                divergence.twin,
                divergence.seed,
                divergence.case,
                divergence.rust,
                divergence.typescript,
                divergence.fixture.display()
            ),
        }
    }
}

impl std::error::Error for TwinDiffError {}

/// The repository root, two levels above this crate.
#[must_use]
pub fn repository_root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .ancestors()
        .nth(2)
        .unwrap_or(manifest)
        .to_path_buf()
}

/// Runs the cases through `replay.mjs` and returns its output per case.
///
/// # Errors
///
/// Returns [`TwinDiffError::Io`] when node fails or prints something other than one output per case.
pub fn replay<T: Twin>(root: &Path, cases: &[T::Case]) -> Result<Vec<Value>, TwinDiffError> {
    let inputs: Vec<Value> = cases.iter().map(T::input).collect();
    let request = json!({ "twin": T::NAME, "cases": inputs }).to_string();
    let mut child = Command::new("node")
        .arg(root.join(REPLAYER))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|error| TwinDiffError::Io(format!("cannot start node: {error}")))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| TwinDiffError::Io("node has no stdin".to_owned()))?;
    stdin
        .write_all(request.as_bytes())
        .map_err(|error| TwinDiffError::Io(format!("cannot write to node: {error}")))?;
    drop(stdin);
    let output = child
        .wait_with_output()
        .map_err(|error| TwinDiffError::Io(format!("node failed: {error}")))?;
    if !output.status.success() {
        return Err(TwinDiffError::Io(format!(
            "{REPLAYER} exited with {}",
            output.status
        )));
    }
    let outputs: Vec<Value> = serde_json::from_slice(&output.stdout)
        .map_err(|error| TwinDiffError::Io(format!("{REPLAYER} printed invalid JSON: {error}")))?;
    if outputs.len() != cases.len() {
        return Err(TwinDiffError::Io(format!(
            "{REPLAYER} returned {} outputs for {} cases",
            outputs.len(),
            cases.len()
        )));
    }
    Ok(outputs)
}

/// Replays every regression fixture of the twin through both sides.
///
/// # Errors
///
/// Returns [`TwinDiffError::Regression`] when a stored output differs from either side.
pub fn check_regressions<T: Twin>(root: &Path) -> Result<usize, TwinDiffError> {
    let mut checked = 0;
    for path in regression_files::<T>(root)? {
        let document = read_json(&path)?;
        let stored = T::cases(&document).map_err(|detail| TwinDiffError::Regression {
            path: path.clone(),
            detail,
        })?;
        let cases: Vec<T::Case> = stored.iter().map(|(case, _)| case.clone()).collect();
        let outputs = replay::<T>(root, &cases)?;
        for ((case, recorded), typescript) in stored.iter().zip(outputs) {
            let rust = T::expected(case);
            if rust != *recorded || typescript != *recorded {
                return Err(TwinDiffError::Regression {
                    path,
                    detail: format!(
                        "{case:?}\n  recorded: {recorded}\n  rust: {rust}\n  typescript: {typescript}"
                    ),
                });
            }
            checked += 1;
        }
    }
    Ok(checked)
}

/// The twin's regression fixture files, sorted. A missing directory has none.
///
/// # Errors
///
/// Returns [`TwinDiffError::Io`] when the directory cannot be listed.
pub fn regression_files<T: Twin>(root: &Path) -> Result<Vec<PathBuf>, TwinDiffError> {
    let directory = root.join(T::REGRESSIONS);
    if !directory.is_dir() {
        return Ok(Vec::new());
    }
    let entries = fs::read_dir(&directory)
        .map_err(|error| TwinDiffError::Io(format!("{}: {error}", directory.display())))?;
    let mut files = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|error| TwinDiffError::Io(format!("{}: {error}", directory.display())))?
            .path();
        let is_twin = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.starts_with(&format!("{}-", T::NAME)) && name.ends_with(".json")
            });
        if is_twin {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// Reads a JSON file.
///
/// # Errors
///
/// Returns [`TwinDiffError::Io`] when the file is missing or not JSON.
pub fn read_json(path: &Path) -> Result<Value, TwinDiffError> {
    let text = fs::read_to_string(path)
        .map_err(|error| TwinDiffError::Io(format!("{}: {error}", path.display())))?;
    serde_json::from_str(&text)
        .map_err(|error| TwinDiffError::Io(format!("{}: {error}", path.display())))
}

/// Runs `count` cases generated from `seed` through both sides.
///
/// # Errors
///
/// Returns [`TwinDiffError::Diverged`] with the shrunk case after writing it as a regression
/// fixture, or [`TwinDiffError::Io`] when the replayer fails.
pub fn check_random<T: Twin>(root: &Path, seed: u64, count: usize) -> Result<(), TwinDiffError> {
    let mut rng = DifferentialRng::new(seed);
    let cases: Vec<T::Case> = (0..count).map(|_| T::generate(&mut rng)).collect();
    let outputs = replay::<T>(root, &cases)?;
    let Some(index) = first_divergence::<T>(&cases, &outputs) else {
        return Ok(());
    };
    let Some(case) = cases.get(index).cloned() else {
        return Ok(());
    };
    let case = shrink::<T>(root, case)?;
    let typescript = replay::<T>(root, std::slice::from_ref(&case))?
        .into_iter()
        .next()
        .unwrap_or(Value::Null);
    let name = format!("{}-seed-{seed}-case-{index}", T::NAME);
    let fixture = root.join(T::REGRESSIONS).join(format!("{name}.json"));
    write_fixture(&fixture, &T::document(&case, &name))?;
    Err(TwinDiffError::Diverged(Box::new(Divergence {
        twin: T::NAME,
        seed,
        case: format!("{case:?}"),
        rust: T::expected(&case),
        typescript,
        fixture,
    })))
}

fn first_divergence<T: Twin>(cases: &[T::Case], outputs: &[Value]) -> Option<usize> {
    cases
        .iter()
        .zip(outputs)
        .position(|(case, typescript)| T::expected(case) != *typescript)
}

fn shrink<T: Twin>(root: &Path, mut case: T::Case) -> Result<T::Case, TwinDiffError> {
    for _ in 0..MAX_SHRINK_ROUNDS {
        let candidates = T::shrink(&case);
        if candidates.is_empty() {
            break;
        }
        let outputs = replay::<T>(root, &candidates)?;
        let Some(smaller) = first_divergence::<T>(&candidates, &outputs)
            .and_then(|index| candidates.get(index).cloned())
        else {
            break;
        };
        case = smaller;
    }
    Ok(case)
}

fn write_fixture(path: &Path, document: &Value) -> Result<(), TwinDiffError> {
    let error =
        |error: &dyn fmt::Display| TwinDiffError::Io(format!("{}: {error}", path.display()));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|failure| error(&failure))?;
    }
    let mut text = serde_json::to_string_pretty(document).map_err(|failure| error(&failure))?;
    text.push('\n');
    fs::write(path, text).map_err(|failure| error(&failure))
}

/// A number in `low..=high`.
pub fn between(rng: &mut DifferentialRng, low: i64, high: i64) -> i64 {
    let span = u64::try_from(i128::from(high) - i128::from(low) + 1).unwrap_or(u64::MAX);
    let offset = i128::from(rng.below(span));
    i64::try_from(i128::from(low) + offset).unwrap_or(low)
}

/// One of `values`, or zero when it is empty.
pub fn pick(rng: &mut DifferentialRng, values: &[i64]) -> i64 {
    values.get(rng.index(values.len())).copied().unwrap_or(0)
}

/// Smaller values to try for one number: zero, then halfway towards it.
#[must_use]
pub fn smaller(value: i64) -> Vec<i64> {
    let mut values = Vec::new();
    if value != 0 {
        values.push(0);
    }
    let half = value / 2;
    if half != 0 && half != value {
        values.push(half);
    }
    values
}

/// Reads an `i64` field.
///
/// # Errors
///
/// Returns the field name when it is missing or not an integer.
pub fn integer(value: &Value, field: &str) -> Result<i64, String> {
    value
        .get(field)
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("{field} must be an integer"))
}

/// Reads an array field.
///
/// # Errors
///
/// Returns the field name when it is missing or not an array.
pub fn array<'a>(value: &'a Value, field: &str) -> Result<&'a [Value], String> {
    value
        .get(field)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| format!("{field} must be an array"))
}

/// Reads a string field.
///
/// # Errors
///
/// Returns the field name when it is missing or not a string.
pub fn string<'a>(value: &'a Value, field: &str) -> Result<&'a str, String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{field} must be a string"))
}
