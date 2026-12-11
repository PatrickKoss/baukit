//! Fails a test on the runtime assertions of `baukit_trace`.
//!
//! `always!` and `unreachable!` report a failure instead of panicking, so a
//! test passes unless it asks. Call [`check`] at the end of a test, or from a
//! shared test-support helper, to fail it on any failure this process saw.
//! `sometimes!` and `reachable!` coverage spans processes; the
//! `assertion-coverage` gate step checks it from the `BAUKIT_ASSERT_OUTPUT`
//! files.
//!
//! ```
//! use baukit_trace::always;
//!
//! always!(1 + 1 == 2, "math.adds");
//! baukit_test::assertions::check();
//! ```

use std::fmt::Write as _;

pub use baukit_trace::{ASSERT_OUTPUT_ENV, AssertionFailure, AssertionKind};

/// Returns and clears the `always!` and `unreachable!` failures this process
/// recorded since the last call.
#[must_use]
pub fn failures() -> Vec<AssertionFailure> {
    baukit_trace::take_failures()
}

/// Panics with every `always!` and `unreachable!` failure this process
/// recorded since the last call, and clears them.
pub fn check() {
    let failures = failures();
    if failures.is_empty() {
        return;
    }
    panic!("{}", describe(&failures));
}

fn describe(failures: &[AssertionFailure]) -> String {
    let mut message = String::from("runtime assertions failed:");
    for failure in failures {
        let _ = write!(
            message,
            "\n  {}!(\"{}\") at {}:{} failed {} time(s)",
            failure.kind.as_str(),
            failure.id,
            failure.file,
            failure.line,
            failure.count
        );
    }
    message
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, PoisonError};

    use baukit_trace::{always, sometimes, unreachable};

    use super::*;

    static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn check_passes_when_every_assertion_held() {
        let _guard = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = failures();
        always!(true, "check.held");
        sometimes!(false, "check.not_yet");
        check();
    }

    #[test]
    fn check_fails_the_test_on_each_failure_and_then_clears_them() {
        let _guard = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = failures();
        always!(false, "check.broken");
        unreachable!("check.reached");
        let Err(payload) = std::panic::catch_unwind(check) else {
            panic!("check passed despite two failures");
        };
        let message = payload
            .downcast_ref::<String>()
            .cloned()
            .unwrap_or_default();
        assert!(message.contains("always!(\"check.broken\")"), "{message}");
        assert!(
            message.contains("unreachable!(\"check.reached\")"),
            "{message}"
        );
        check();
    }
}
