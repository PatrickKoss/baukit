//! Makes every panic of the process visible without its text, which can hold user data.

use std::{
    io::Write as _,
    panic::{self, Location, PanicHookInfo},
    sync::Once,
};

use baukit_core::clock::{Clock as _, SystemClock};
use serde_json::json;

use crate::{DeploymentEnvironment, MetricLabel};

/// Counter metric for panics, labeled `file` and `line`.
pub const PANICS_TOTAL: &str = "panics_total";

const PANIC_TARGET: &str = "baukit::panic";
const PANIC_MESSAGE: &str = "panicked";
const UNKNOWN_FILE: &str = "unknown";
const REGISTRY_SOURCES: &str = "/registry/src/";
const GIT_CHECKOUTS: &str = "/git/checkouts/";
const RUSTC_SOURCES: &str = "/rustc/";

type PanicHook = Box<dyn Fn(&PanicHookInfo<'_>) + Send + Sync + 'static>;

/// Installs the hook once per process, so one panic counts once.
///
/// A hook the process installed earlier still runs afterwards. The standard library's own hook
/// prints the panic text to standard error, so it runs only in the local environment.
pub(crate) fn install(environment: DeploymentEnvironment) {
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        metrics::describe_counter!(PANICS_TOTAL, "Panics by the source line that raised them");
        let earlier = earlier_hook(environment);
        panic::set_hook(Box::new(move |info| {
            report(info.location());
            if let Some(earlier) = &earlier {
                earlier(info);
            }
        }));
    });
}

fn earlier_hook(environment: DeploymentEnvironment) -> Option<PanicHook> {
    let earlier = panic::take_hook();
    let standard = panic::take_hook();
    let prints_text = std::ptr::eq(&raw const *earlier, &raw const *standard);
    (!prints_text || environment == DeploymentEnvironment::Local).then_some(earlier)
}

fn report(location: Option<&Location<'_>>) {
    let (file, line) = location.map_or((UNKNOWN_FILE, 0), |location| {
        (source_file(location.file()), location.line())
    });
    metrics::counter!(
        PANICS_TOTAL,
        "file" => MetricLabel::bounded(file.to_owned()).as_label(),
        "line" => MetricLabel::bounded(line.to_string()).as_label(),
    )
    .increment(1);
    if tracing::enabled!(target: PANIC_TARGET, tracing::Level::ERROR) {
        tracing::error!(
            target: PANIC_TARGET,
            { code.filepath = file, code.lineno = line },
            "{PANIC_MESSAGE}"
        );
    } else {
        report_without_subscriber(file, line);
    }
}

/// Keeps the line when a log filter hides it or no subscriber is installed.
fn report_without_subscriber(file: &str, line: u32) {
    let entry = json!({
        "timestamp": format!("{:.9}", SystemClock.now()),
        "level": "ERROR",
        "target": PANIC_TARGET,
        "message": PANIC_MESSAGE,
        "code.filepath": file,
        "code.lineno": line,
    });
    let _closed_stderr = writeln!(std::io::stderr(), "{entry}");
}

/// Cuts the build host's directories off the path of a dependency or of the standard library.
fn source_file(path: &str) -> &str {
    let after_directory = |marker: &str| {
        path.split_once(marker)
            .and_then(|(_, rest)| rest.split_once('/'))
            .map(|(_, file)| file)
    };
    after_directory(REGISTRY_SOURCES)
        .or_else(|| after_directory(GIT_CHECKOUTS))
        .or_else(|| after_directory(RUSTC_SOURCES))
        .unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    const CHILD_PROCESS: &str = "BAUKIT_TEST_PANIC_HOOK_CHILD";

    #[test]
    fn the_hook_works_without_a_recorder_or_a_subscriber() {
        if std::env::var_os(CHILD_PROCESS).is_some() {
            drop(panic::take_hook());
            install(DeploymentEnvironment::Production);
            install(DeploymentEnvironment::Production);
            std::thread::spawn(|| panic!("a text"))
                .join()
                .expect_err("the thread panics");
            return;
        }
        let output = Command::new(std::env::current_exe().expect("the test executable has a path"))
            .env(CHILD_PROCESS, "1")
            .args([
                "--exact",
                "panics::tests::the_hook_works_without_a_recorder_or_a_subscriber",
                "--nocapture",
            ])
            .output()
            .expect("the child starts");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert_eq!(stderr.matches(PANIC_TARGET).count(), 1, "{stderr}");
        assert!(!stderr.contains("a text"), "{stderr}");
    }

    #[test]
    fn source_files_lose_the_directories_of_the_build_host() {
        for (path, file) in [
            ("crates/shop-api/src/lib.rs", "crates/shop-api/src/lib.rs"),
            (
                "/usr/local/cargo/registry/src/index.crates.io-1949cf8c/jiff-0.2.1/src/span.rs",
                "jiff-0.2.1/src/span.rs",
            ),
            (
                "/usr/local/cargo/git/checkouts/baukit-13f2/0a1b2c3/rust/crates/baukit-http/src/lib.rs",
                "0a1b2c3/rust/crates/baukit-http/src/lib.rs",
            ),
            (
                "/rustc/20ddd0171/library/core/src/option.rs",
                "library/core/src/option.rs",
            ),
        ] {
            assert_eq!(source_file(path), file);
        }
    }
}
