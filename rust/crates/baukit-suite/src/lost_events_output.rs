//! Runs one test of this binary in a child process and reads what it reported as lost.

use std::process::Command;

const CHILD_ENV: &str = "BAUKIT_SUITE_LOST_EVENTS_CHILD";
const LOST: &str = "baukit-trace lost events after an error: ";

pub(crate) fn in_child() -> bool {
    std::env::var_os(CHILD_ENV).is_some()
}

/// The reasons the test `name` reports when [`in_child`] is true. `module` is its `module_path!()`.
pub(crate) fn reported_by(
    module: &str,
    name: &str,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let (_, module) = module.split_once("::").ok_or("the crate root")?;
    let output = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            &format!("{module}::{name}"),
            "--include-ignored",
            "--nocapture",
        ])
        .env(CHILD_ENV, "1")
        .output()?;
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{output:?}"
    );
    Ok(String::from_utf8(output.stderr)?
        .lines()
        .filter_map(|line| line.split_once(LOST))
        .map(|(_, reason)| reason.to_owned())
        .collect())
}
