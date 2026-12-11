//! Runtime assertions: `always!`, `sometimes!`, `reachable!` and `unreachable!`.
//!
//! Each macro takes a string literal id and returns `bool`, so the caller can
//! take an error branch instead of panicking. The semantics follow the usual
//! property kinds of deterministic testing:
//!
//! - `always!(cond, "id")` fails when `cond` is false. An `always!` that never
//!   runs passes.
//! - `sometimes!(cond, "id")` passes once `cond` was true at least once.
//! - `reachable!("id")` passes once it ran.
//! - `unreachable!("id")` fails when it runs.
//!
//! A failure of `always!` or `unreachable!` increments
//! `baukit_assertion_failures_total{id, kind}`, and logs `assertion failed`
//! at `error` under target `baukit::assert`, which an OpenTelemetry layer
//! exports as the span event `assertion.failed`. The process also keeps the
//! failure for [`take_failures`], which `baukit_test::assertions::check()`
//! reads to fail a test.
//!
//! When `BAUKIT_ASSERT_OUTPUT` names a directory, every process appends one
//! JSONL line per distinct `(kind, id, passed)` outcome to
//! `assertions-<pid>.jsonl` in it. `scripts/assertion-coverage.py` reads those
//! files to fail on a `sometimes!` or `reachable!` that never held.
//!
//! ```
//! use baukit_trace::{always, sometimes};
//!
//! let attempts = 2_u32;
//! if !always!(attempts > 0, "job.attempts_positive", { attempts: attempts }) {
//!     // take the error branch
//! }
//! sometimes!(attempts > 1, "job.retried");
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, PoisonError};

#[doc(hidden)]
pub use tracing as __tracing;

/// Names the directory each process writes its assertion JSONL file to.
pub const ASSERT_OUTPUT_ENV: &str = "BAUKIT_ASSERT_OUTPUT";

/// The counter a failed `always!` or `unreachable!` increments.
pub const ASSERTION_FAILURES_METRIC: &str = "baukit_assertion_failures_total";

/// The `tracing` target of the `assertion failed` event.
pub const ASSERT_TARGET: &str = "baukit::assert";

/// Which assertion macro produced an outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AssertionKind {
    /// `always!`: the condition holds every time it runs.
    Always,
    /// `sometimes!`: the condition holds at least once.
    Sometimes,
    /// `reachable!`: the line runs at least once.
    Reachable,
    /// `unreachable!`: the line never runs.
    Unreachable,
}

impl AssertionKind {
    /// The `kind` label and JSONL value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Sometimes => "sometimes",
            Self::Reachable => "reachable",
            Self::Unreachable => "unreachable",
        }
    }

    const fn fails_when_not_passed(self) -> bool {
        matches!(self, Self::Always | Self::Unreachable)
    }
}

/// The id of an assertion: the string literal of its macro call.
///
/// Only the macros build one, so its values are bounded by the source and are
/// safe as a metric label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssertionId(&'static str);

impl AssertionId {
    #[doc(hidden)]
    #[must_use]
    pub const fn __from_literal(id: &'static str) -> Self {
        Self(id)
    }

    /// The literal id.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

/// Where an assertion sits in the source.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct Site {
    pub kind: AssertionKind,
    pub id: AssertionId,
    pub file: &'static str,
    pub line: u32,
}

/// A failed `always!` or `unreachable!` this process saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssertionFailure {
    /// The macro that failed.
    pub kind: AssertionKind,
    /// The literal id of the assertion.
    pub id: &'static str,
    /// The source file of the first failure.
    pub file: &'static str,
    /// The source line of the first failure.
    pub line: u32,
    /// How often it failed since the last [`take_failures`].
    pub count: u64,
}

type FailureKey = (AssertionKind, &'static str);

fn failures() -> &'static Mutex<BTreeMap<FailureKey, AssertionFailure>> {
    static FAILURES: OnceLock<Mutex<BTreeMap<FailureKey, AssertionFailure>>> = OnceLock::new();
    FAILURES.get_or_init(Mutex::default)
}

/// Returns and clears the failures this process recorded.
#[must_use]
pub fn take_failures() -> Vec<AssertionFailure> {
    let mut guard = failures().lock().unwrap_or_else(PoisonError::into_inner);
    std::mem::take(&mut *guard).into_values().collect()
}

/// Records one evaluation and returns `passed`.
#[doc(hidden)]
pub fn __record(site: Site, passed: bool) -> bool {
    if site.kind.fails_when_not_passed() && !passed {
        report_failure(site);
    }
    write_output(site, passed);
    passed
}

fn report_failure(site: Site) {
    metrics::counter!(
        ASSERTION_FAILURES_METRIC,
        "id" => site.id.as_str(),
        "kind" => site.kind.as_str()
    )
    .increment(1);
    let mut guard = failures().lock().unwrap_or_else(PoisonError::into_inner);
    guard
        .entry((site.kind, site.id.as_str()))
        .or_insert(AssertionFailure {
            kind: site.kind,
            id: site.id.as_str(),
            file: site.file,
            line: site.line,
            count: 0,
        })
        .count += 1;
}

struct Output {
    path: PathBuf,
    written: Mutex<BTreeSet<(AssertionKind, &'static str, bool)>>,
}

fn output() -> Option<&'static Output> {
    static OUTPUT: OnceLock<Option<Output>> = OnceLock::new();
    OUTPUT
        .get_or_init(|| {
            let directory =
                std::env::var_os(ASSERT_OUTPUT_ENV).filter(|value| !value.is_empty())?;
            let path =
                PathBuf::from(directory).join(format!("assertions-{}.jsonl", std::process::id()));
            Some(Output {
                path,
                written: Mutex::default(),
            })
        })
        .as_ref()
}

fn write_output(site: Site, passed: bool) {
    let Some(output) = output() else {
        return;
    };
    let first = output
        .written
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert((site.kind, site.id.as_str(), passed));
    if !first {
        return;
    }
    let line = encode(site, passed);
    let result = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&output.path)
        .and_then(|mut file| file.write_all(line.as_bytes()));
    if let Err(error) = result {
        tracing::warn!(
            target: ASSERT_TARGET,
            path = %output.path.display(),
            %error,
            "assertion output not written"
        );
    }
}

fn encode(site: Site, passed: bool) -> String {
    let mut line = String::from("{\"kind\":\"");
    line.push_str(site.kind.as_str());
    line.push_str("\",\"id\":");
    crate::encode::write_string(&mut line, site.id.as_str());
    line.push_str(",\"passed\":");
    line.push_str(if passed { "true" } else { "false" });
    line.push_str(",\"file\":");
    crate::encode::write_string(&mut line, site.file);
    line.push_str(",\"line\":");
    line.push_str(&site.line.to_string());
    line.push_str("}\n");
    line
}

#[doc(hidden)]
#[macro_export]
macro_rules! __assertion {
    ($kind:ident, $passed:expr, $id:literal, { $($fk:ident : $fv:expr),* $(,)? }) => {{
        let site = $crate::assert::Site {
            kind: $crate::assert::AssertionKind::$kind,
            id: $crate::assert::AssertionId::__from_literal(concat!($id)),
            file: file!(),
            line: line!(),
        };
        let passed: bool = $passed;
        let failed = !passed
            && matches!(
                site.kind,
                $crate::assert::AssertionKind::Always | $crate::assert::AssertionKind::Unreachable
            );
        if failed {
            $crate::assert::__tracing::event!(
                name: "assertion.failed",
                target: "baukit::assert",
                $crate::assert::__tracing::Level::ERROR,
                assertion.id = %site.id.as_str(),
                assertion.kind = %site.kind.as_str(),
                code.filepath = %site.file,
                code.lineno = site.line,
                $(assertion.$fk = $fv,)*
                message = "assertion failed",
            );
        }
        $crate::assert::__record(site, passed)
    }};
}

/// Asserts that `cond` holds every time this line runs. Returns `cond`.
///
/// `always!(cond, "id")` or `always!(cond, "id", { key: value })`. The id must
/// be a string literal. The fields go only to the `assertion failed` event;
/// each value must implement `tracing::Value`.
#[macro_export]
macro_rules! always {
    ($cond:expr, $id:literal $(, { $($fk:ident : $fv:expr),* $(,)? })? $(,)?) => {
        $crate::__assertion!(Always, $cond, $id, { $($($fk: $fv),*)? })
    };
}

/// Asserts that `cond` holds at least once over a test run. Returns `cond`.
///
/// Never fails at runtime; `scripts/assertion-coverage.py` fails when no
/// process saw it hold.
#[macro_export]
macro_rules! sometimes {
    ($cond:expr, $id:literal $(, { $($fk:ident : $fv:expr),* $(,)? })? $(,)?) => {
        $crate::__assertion!(Sometimes, $cond, $id, { $($($fk: $fv),*)? })
    };
}

/// Asserts that this line runs at least once over a test run. Returns `true`.
#[macro_export]
macro_rules! reachable {
    ($id:literal $(, { $($fk:ident : $fv:expr),* $(,)? })? $(,)?) => {
        $crate::__assertion!(Reachable, true, $id, { $($($fk: $fv),*)? })
    };
}

/// Asserts that this line never runs. Returns `false`, and reports a failure
/// instead of panicking.
#[macro_export]
macro_rules! unreachable {
    ($id:literal $(, { $($fk:ident : $fv:expr),* $(,)? })? $(,)?) => {
        $crate::__assertion!(Unreachable, false, $id, { $($($fk: $fv),*)? })
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_one_json_line_per_outcome() {
        let site = Site {
            kind: AssertionKind::Sometimes,
            id: AssertionId::__from_literal("job.\"retried\""),
            file: "src/lib.rs",
            line: 7,
        };
        assert_eq!(
            encode(site, true),
            "{\"kind\":\"sometimes\",\"id\":\"job.\\\"retried\\\"\",\"passed\":true,\"file\":\"src/lib.rs\",\"line\":7}\n"
        );
    }
}
