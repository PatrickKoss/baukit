use std::path::Path;

use anyhow::Result;

use crate::{
    Manifest,
    doctor_layout::{files, product_path, read_text, symbols},
};

fn is_test_file(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        let name = name.to_string_lossy();
        name.contains(".test.") || name.contains(".spec.")
    })
}

const WEB_API_WIRING: &str = "traceparentProvider:";

/// True when an option `traceparentProvider` takes its value from a telemetry object.
fn passes_telemetry_trace_context(source: &str) -> bool {
    let compact = symbols(source, false)
        .split_whitespace()
        .collect::<String>();
    compact.split(WEB_API_WIRING).skip(1).any(|value| {
        value
            .split(|character: char| {
                !character.is_ascii_alphanumeric() && character != '_' && character != '.'
            })
            .next()
            .is_some_and(|expression| expression.to_ascii_lowercase().contains("telemetry"))
    })
}

/// The web API client must pass the telemetry trace context, wherever the product keeps it.
pub(super) fn validate_web_api_wiring(
    root: &Path,
    manifest: &Manifest,
    failures: &mut Vec<String>,
) -> Result<()> {
    let paths = if let Some(relative) = manifest.doctor.sources.get("web_api") {
        vec![product_path(root, relative)?]
    } else {
        let mut sources = files(&root.join("web/src"), "ts")?;
        sources.extend(files(&root.join("web/src"), "tsx")?);
        sources.retain(|path| !is_test_file(path));
        sources
    };
    for path in paths {
        if path.is_file() && passes_telemetry_trace_context(&read_text(&path)?) {
            return Ok(());
        }
    }
    failures.push(
        "missing web_api wiring (expected `createApiRuntime({ traceparentProvider: telemetry.traceparentProvider })` in web/src)"
            .to_owned(),
    );
    Ok(())
}
