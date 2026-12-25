//! What the process shows of a panic. Each case runs in a child process, because the hook, the
//! recorder and the subscriber are process-wide.

use std::{
    fmt,
    hint::black_box,
    panic,
    process::{Command, Output},
    sync::atomic::{AtomicU32, Ordering},
    thread,
};

use baukit_telemetry::{
    DeploymentEnvironment, LogFormat, ProcessKind, ServiceIdentity, Telemetry, TelemetryBuilder,
    TelemetryError, tracing,
};
use serde_json::Value;

const CHILD_PROCESS: &str = "BAUKIT_TEST_PANICS_CHILD";
const USER_TEXT: &str = "ada@example.com";
const PANIC_TARGET: &str = "baukit::panic";

fn builder(environment: DeploymentEnvironment) -> TelemetryBuilder {
    let identity = ServiceIdentity::new("shop", ProcessKind::Api, "1.4.2", "a1b2c3d", environment);
    TelemetryBuilder::new(identity)
        .log_format(LogFormat::Json)
        .filter("info")
        .sdk_disabled(true)
}

/// Runs `body` in a child process that starts with the standard library's panic hook, and returns
/// the output of the child to the parent.
fn in_child(test: &str, body: impl FnOnce()) -> Option<Output> {
    if std::env::var_os(CHILD_PROCESS).is_some() {
        drop(panic::take_hook());
        body();
        return None;
    }
    let output = Command::new(std::env::current_exe().expect("the test executable has a path"))
        .env(CHILD_PROCESS, "1")
        .args([
            "--exact",
            &format!("panics::{test}"),
            "--quiet",
            "--nocapture",
        ])
        .output()
        .expect("the child starts");
    assert!(
        output.status.success(),
        "{}\n{}",
        text(&output.stdout),
        text(&output.stderr)
    );
    Some(output)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn panic_with_user_text() {
    thread::spawn(|| panic!("no account for {USER_TEXT}"))
        .join()
        .expect_err("the thread panics");
}

fn panic_lines(output: &[u8]) -> Vec<Value> {
    text(output)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|entry| entry["target"] == PANIC_TARGET)
        .collect()
}

fn panic_samples(telemetry: &Telemetry) -> Vec<String> {
    telemetry
        .prometheus_handle()
        .render()
        .lines()
        .filter(|line| line.starts_with("panics_total"))
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_panic_is_one_log_line_and_one_count_without_its_text() {
    let Some(output) = in_child(
        "a_panic_is_one_log_line_and_one_count_without_its_text",
        || {
            let telemetry = builder(DeploymentEnvironment::Testing)
                .init()
                .expect("telemetry starts");
            assert!(matches!(
                builder(DeploymentEnvironment::Testing).init(),
                Err(TelemetryError::AlreadyInitialized)
            ));

            panic_with_user_text();

            let samples = panic_samples(&telemetry);
            assert_eq!(samples.len(), 1, "{samples:?}");
            assert!(samples[0].contains("tests/panics.rs\""), "{samples:?}");
            assert!(samples[0].ends_with(" 1"), "{samples:?}");
        },
    ) else {
        return;
    };
    let lines = panic_lines(&output.stdout);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["level"], "ERROR");
    assert_eq!(lines[0]["message"], "panicked");
    assert!(
        lines[0]["code.filepath"]
            .as_str()
            .is_some_and(|file| file.ends_with("tests/panics.rs"))
    );
    assert!(
        lines[0]["code.lineno"]
            .as_u64()
            .is_some_and(|line| line > 0)
    );
    for stream in [&output.stdout, &output.stderr] {
        assert!(!text(stream).contains(USER_TEXT), "{}", text(stream));
    }
}

#[test]
fn an_overflow_names_the_line_of_the_arithmetic() {
    let Some(output) = in_child("an_overflow_names_the_line_of_the_arithmetic", || {
        let telemetry = builder(DeploymentEnvironment::Testing)
            .init()
            .expect("telemetry starts");
        let line = line!() + 1;
        let sum = thread::spawn(|| black_box(u32::MAX) + black_box(1)).join();
        assert!(sum.is_err());
        let samples = panic_samples(&telemetry);
        assert!(
            samples[0].contains(&format!("line=\"{line}\"")),
            "{samples:?}"
        );
    }) else {
        return;
    };
    assert_eq!(panic_lines(&output.stdout).len(), 1);
}

#[test]
fn a_hook_the_process_installed_earlier_still_runs_once() {
    static CALLS: AtomicU32 = AtomicU32::new(0);
    in_child(
        "a_hook_the_process_installed_earlier_still_runs_once",
        || {
            panic::set_hook(Box::new(|_| {
                CALLS.fetch_add(1, Ordering::Relaxed);
            }));
            let telemetry = builder(DeploymentEnvironment::Testing)
                .init()
                .expect("telemetry starts");
            panic_with_user_text();
            assert_eq!(CALLS.load(Ordering::Relaxed), 1);
            assert_eq!(panic_samples(&telemetry).len(), 1);
        },
    );
}

#[test]
fn a_local_process_still_prints_the_panic_text() {
    let Some(output) = in_child("a_local_process_still_prints_the_panic_text", || {
        let _telemetry = builder(DeploymentEnvironment::Local)
            .init()
            .expect("telemetry starts");
        panic_with_user_text();
    }) else {
        return;
    };
    assert_eq!(panic_lines(&output.stdout).len(), 1);
    assert!(text(&output.stderr).contains(USER_TEXT));
}

#[test]
fn a_log_filter_does_not_hide_a_panic() {
    let Some(output) = in_child("a_log_filter_does_not_hide_a_panic", || {
        let telemetry = builder(DeploymentEnvironment::Testing)
            .filter("off")
            .init()
            .expect("telemetry starts");
        panic_with_user_text();
        assert_eq!(panic_samples(&telemetry).len(), 1);
    }) else {
        return;
    };
    assert_eq!(panic_lines(&output.stdout).len(), 0);
    assert_eq!(panic_lines(&output.stderr).len(), 1);
}

struct PanicsWhenShown;

impl fmt::Display for PanicsWhenShown {
    fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
        panic!("no text for {USER_TEXT}")
    }
}

#[test]
fn a_field_that_panics_while_it_is_logged_does_not_block_the_hook() {
    let Some(output) = in_child(
        "a_field_that_panics_while_it_is_logged_does_not_block_the_hook",
        || {
            let telemetry = builder(DeploymentEnvironment::Testing)
                .init()
                .expect("telemetry starts");
            let logging: [fn(); 3] = [
                || tracing::info!(value = %PanicsWhenShown, "event"),
                || drop(tracing::info_span!("inner", value = %PanicsWhenShown)),
                || {
                    tracing::Span::current()
                        .record("late", tracing::field::display(PanicsWhenShown));
                },
            ];
            for log in logging {
                thread::spawn(move || {
                    tracing::info_span!("outer", late = tracing::field::Empty).in_scope(log);
                })
                .join()
                .expect_err("the field panics");
            }
            let samples = panic_samples(&telemetry);
            assert_eq!(samples.len(), 1, "{samples:?}");
            assert!(samples[0].ends_with(" 3"), "{samples:?}");
        },
    ) else {
        return;
    };
    assert_eq!(panic_lines(&output.stdout).len(), 3);
}
