//! Finds the app code that sends error reports through the baukit telemetry client.

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::{
    doctor_layout::{files, is_fixture_path, read_text},
    identity::uncommented,
};

const PACKAGES: [&str; 2] = ["@baukit/telemetry-web", "@baukit/telemetry-native"];

/// The exports that build a report. The packages also hold an error screen that sends nothing.
const SENDERS: [&str; 2] = ["createTelemetryClient", "otlpLogsRequest"];

const EXTENSIONS: [&str; 8] = ["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"];

const TEST_DIRECTORIES: [&str; 5] = ["__tests__", "__mocks__", "e2e", "test", "tests"];

/// The first source file under `root` that sends reports, relative to it, or `None` when no app
/// of the product does. A directory without a `baukit.toml` is not a product.
///
/// # Errors
///
/// Returns an error when a source file cannot be listed or read.
pub fn sender(root: &Path) -> Result<Option<PathBuf>> {
    if !root.join("baukit.toml").is_file() {
        return Ok(None);
    }
    let mut paths = Vec::new();
    for extension in EXTENSIONS {
        paths.extend(files(root, extension)?);
    }
    paths.sort();
    for path in paths {
        let relative = path.strip_prefix(root).unwrap_or(&path);
        if !is_fixture_path(relative) && !is_test(relative) && sends_reports(&read_text(&path)?) {
            return Ok(Some(relative.to_owned()));
        }
    }
    Ok(None)
}

fn is_test(relative: &Path) -> bool {
    let name = relative.file_name().unwrap_or_default().to_string_lossy();
    name.contains(".test.")
        || name.contains(".spec.")
        || relative.components().any(|part| {
            part.as_os_str()
                .to_str()
                .is_some_and(|part| TEST_DIRECTORIES.contains(&part))
        })
}

fn sends_reports(source: &str) -> bool {
    if !PACKAGES.iter().any(|package| source.contains(package)) {
        return false;
    }
    let code = uncommented(source, false);
    PACKAGES.iter().any(|package| code.contains(package))
        && code
            .split(|character: char| !character.is_ascii_alphanumeric() && character != '_')
            .any(|word| SENDERS.contains(&word))
}

#[cfg(test)]
mod tests {
    use super::sends_reports;

    #[test]
    fn a_file_that_builds_the_client_sends_reports() {
        for source in [
            "import { createTelemetryClient } from '@baukit/telemetry-web';\nexport const client = createTelemetryClient({});",
            "import * as telemetry from \"@baukit/telemetry-native\";\ntelemetry.createTelemetryClient({});",
            "import { otlpLogsRequest } from '@baukit/telemetry-web/core';",
        ] {
            assert!(sends_reports(source), "{source}");
        }
    }

    #[test]
    fn a_file_that_only_shows_the_error_screen_or_names_the_client_does_not() {
        for source in [
            "import { AppErrorBoundary, type TelemetryClient } from '@baukit/telemetry-web';",
            "// createTelemetryClient left out\nimport { FailureScreen } from '@baukit/telemetry-web';",
            "/* import { createTelemetryClient } from '@baukit/telemetry-web'; */",
            "import { createTelemetryClient } from './own-telemetry';",
        ] {
            assert!(!sends_reports(source), "{source}");
        }
    }
}
