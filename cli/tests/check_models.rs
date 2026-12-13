use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result};

const CLEAN_EXIT: i32 = 0;
const FINDINGS_EXIT: i32 = 1;

fn check(root: &Path) -> Result<(i32, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["check", "model-traces", "--root"])
        .arg(root)
        .output()?;
    let code = output.status.code().context("baukit was killed")?;
    Ok((code, String::from_utf8(output.stdout)?))
}

fn write(root: &Path, path: &str, text: &str) -> Result<()> {
    let path = root.join(path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, text)?;
    Ok(())
}

const SPEC: &str = "---- MODULE LeaseTrace ----\nIsGrab ==\n    /\\ IsEvent(\"Grab\")\nIsDrop ==\n    /\\ IsEvent(\"Drop\")\n====\n";
const EMITTER: &str = "const MODEL: &str = \"Lease\";\npub async fn grab() {\n    trace_event!(sink, model: MODEL, node: \"n\", event: \"Grab\", args: {}, state: {});\n    trace_event!(sink, model: MODEL, node: \"n\", event: \"Drop\", args: {}, state: {});\n}\n";
const TRACE_TEST: &str = "#[test]\nfn writes() {\n    let run = TraceRun::new(\"lease\", 1);\n}\n";

fn lease_repo(root: &Path) -> Result<()> {
    write(root, "models/Lease/LeaseTrace.tla", SPEC)?;
    write(
        root,
        "crates/lease/Cargo.toml",
        "[package]\nname = \"lease\"\n",
    )?;
    write(root, "crates/lease/src/lib.rs", EMITTER)?;
    write(root, "crates/lease/tests/trace.rs", TRACE_TEST)
}

#[test]
fn a_model_with_emitter_and_trace_test_passes() -> Result<()> {
    let root = tempfile::tempdir()?;
    lease_repo(root.path())?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, CLEAN_EXIT, "{stdout}");
    Ok(())
}

#[test]
fn a_model_without_a_trace_test_fails() -> Result<()> {
    let root = tempfile::tempdir()?;
    lease_repo(root.path())?;
    fs::remove_file(root.path().join("crates/lease/tests/trace.rs"))?;
    write(root.path(), "crates/other/tests/trace.rs", TRACE_TEST)?;
    write(
        root.path(),
        "crates/other/Cargo.toml",
        "[package]\nname = \"other\"\n",
    )?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, FINDINGS_EXIT, "{stdout}");
    assert!(stdout.contains("models/Lease/LeaseTrace.tla"), "{stdout}");
    assert!(
        stdout.contains("no test writes traces for Lease"),
        "{stdout}"
    );
    Ok(())
}

#[test]
fn a_trace_test_target_outside_the_crate_counts_for_the_crate_that_declares_it() -> Result<()> {
    let root = tempfile::tempdir()?;
    lease_repo(root.path())?;
    fs::remove_file(root.path().join("crates/lease/tests/trace.rs"))?;
    write(
        root.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/lease\"]\n",
    )?;
    write(root.path(), "tests/lease_trace.rs", TRACE_TEST)?;
    write(
        root.path(),
        "crates/lease/Cargo.toml",
        "[package]\nname = \"lease\"\n\n[[test]]\nname = \"lease_trace\"\npath = \"../../tests/lease_trace.rs\"\n",
    )?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, CLEAN_EXIT, "{stdout}");
    Ok(())
}

const HELPER: &str = "impl ModelTrace {\n    pub fn to_dir(dir: &Path) -> Self {\n        let run = TraceRun::new(\"lease\", 0);\n    }\n}\n";
const HELPER_TEST: &str =
    "#[tokio::test]\nasync fn writes() {\n    let trace = ModelTrace::to_dir(dir);\n}\n";

/// The emitter and its trace helper sit in `crates/lease`; the test is a module of a `[[test]]`
/// target that `crates/app` declares in the workspace `tests/`.
fn helper_repo(root: &Path, app_dependencies: &str) -> Result<()> {
    lease_repo(root)?;
    fs::remove_file(root.join("crates/lease/tests/trace.rs"))?;
    write(root, "crates/lease/src/model_trace.rs", HELPER)?;
    write(root, "tests/flows.rs", "mod lease_trace;\n")?;
    write(root, "tests/flows/lease_trace.rs", HELPER_TEST)?;
    write(
        root,
        "crates/app/Cargo.toml",
        &format!(
            "[package]\nname = \"app\"\n\n{app_dependencies}\n[[test]]\nname = \"flows\"\npath = \"../../tests/flows.rs\"\n"
        ),
    )
}

#[test]
fn a_dependent_crate_test_that_calls_a_trace_helper_passes() -> Result<()> {
    let root = tempfile::tempdir()?;
    helper_repo(
        root.path(),
        "[dev-dependencies]\nlease = { path = \"../lease\" }\n",
    )?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, CLEAN_EXIT, "{stdout}");
    Ok(())
}

#[test]
fn a_trace_test_that_is_a_module_of_tests_main_passes() -> Result<()> {
    let root = tempfile::tempdir()?;
    lease_repo(root.path())?;
    fs::remove_file(root.path().join("crates/lease/tests/trace.rs"))?;
    write(root.path(), "tests/main.rs", "mod lease_trace;\n")?;
    write(root.path(), "tests/lease_trace.rs", TRACE_TEST)?;
    write(
        root.path(),
        "crates/lease/Cargo.toml",
        "[package]\nname = \"lease\"\n\n[[test]]\nname = \"integration\"\npath = \"../../tests/main.rs\"\n",
    )?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, CLEAN_EXIT, "{stdout}");
    Ok(())
}

#[test]
fn a_trace_helper_test_in_a_crate_without_the_dependency_fails() -> Result<()> {
    let root = tempfile::tempdir()?;
    helper_repo(root.path(), "[dependencies]\nserde = \"1\"\n")?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, FINDINGS_EXIT, "{stdout}");
    assert!(
        stdout.contains("no test writes traces for Lease"),
        "{stdout}"
    );
    Ok(())
}

#[test]
fn a_renamed_event_in_code_leaves_an_orphan() -> Result<()> {
    let root = tempfile::tempdir()?;
    lease_repo(root.path())?;
    write(
        root.path(),
        "crates/lease/src/lib.rs",
        &EMITTER.replace("\"Drop\"", "\"Release\""),
    )?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, FINDINGS_EXIT, "{stdout}");
    assert!(
        stdout.contains("models/Lease/LeaseTrace.tla:5:"),
        "{stdout}"
    );
    assert!(stdout.contains("event \"Drop\""), "{stdout}");
    assert!(!stdout.contains("event \"Grab\""), "{stdout}");
    Ok(())
}

#[test]
fn a_database_record_emitter_passes() -> Result<()> {
    let root = tempfile::tempdir()?;
    lease_repo(root.path())?;
    let emitter = EMITTER.replace(
        "trace_event!(sink, model: MODEL, node: \"n\", event: ",
        "TraceRecord::new(MODEL, \"n\", ",
    );
    write(root.path(), "crates/lease/src/lib.rs", &emitter)?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, CLEAN_EXIT, "{stdout}");
    Ok(())
}

#[test]
fn a_database_record_emitter_still_needs_every_event() -> Result<()> {
    let root = tempfile::tempdir()?;
    lease_repo(root.path())?;
    let emitter = "const MODEL: &str = \"Lease\";\nfn grab() -> TraceRecord {\n    TraceRecord::new(MODEL, \"n\", \"Grab\")\n}\n";
    write(root.path(), "crates/lease/src/lib.rs", emitter)?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, FINDINGS_EXIT, "{stdout}");
    assert!(stdout.contains("event \"Drop\""), "{stdout}");
    Ok(())
}

#[test]
fn a_trace_spec_without_an_emitter_fails() -> Result<()> {
    let root = tempfile::tempdir()?;
    lease_repo(root.path())?;
    write(
        root.path(),
        "crates/lease/src/lib.rs",
        &EMITTER.replace("\"Lease\"", "\"Other\""),
    )?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, FINDINGS_EXIT, "{stdout}");
    assert!(
        stdout.contains("no Rust file calls trace_event!, protocol_event! or TraceRecord::new( and no TypeScript file emits through @baukit/trace-validation for model \"Lease\""),
        "{stdout}"
    );
    Ok(())
}

const TS_TEST: &str = "import { traceSinkFromEnv, TraceRun } from '@baukit/trace-validation';\nconst sink = traceSinkFromEnv(new TraceRun('lease', 1));\nsink.emit({ model: 'Lease', node: 'n', event: 'Grab' });\nsink.emit({ model: 'Lease', node: 'n', event: 'Drop' });\n";

fn typescript_lease_repo(root: &Path) -> Result<()> {
    write(root, "models/Lease/LeaseTrace.tla", SPEC)?;
    write(root, "packages/lease/package.json", "{}")?;
    write(root, "packages/lease/src/lease.test.ts", TS_TEST)
}

#[test]
fn a_typescript_test_emitter_passes() -> Result<()> {
    let root = tempfile::tempdir()?;
    typescript_lease_repo(root.path())?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, CLEAN_EXIT, "{stdout}");
    Ok(())
}

#[test]
fn a_typescript_emitter_without_a_test_file_fails() -> Result<()> {
    let root = tempfile::tempdir()?;
    typescript_lease_repo(root.path())?;
    fs::rename(
        root.path().join("packages/lease/src/lease.test.ts"),
        root.path().join("packages/lease/src/lease.ts"),
    )?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, FINDINGS_EXIT, "{stdout}");
    assert!(
        stdout.contains("no test writes traces for Lease"),
        "{stdout}"
    );
    Ok(())
}

#[test]
fn a_typescript_test_kit_emits_from_a_source_file() -> Result<()> {
    let root = tempfile::tempdir()?;
    typescript_lease_repo(root.path())?;
    write(
        root.path(),
        "packages/lease/src/kit.ts",
        "/** A sink of `@baukit/trace-validation`. */\nsink.emit({ model: 'Lease', node: 'n', event: 'Grab' });\nsink.emit({ model: 'Lease', node: 'n', event: 'Drop' });\n",
    )?;
    write(
        root.path(),
        "packages/lease/src/lease.test.ts",
        "import { TraceRun } from '@baukit/trace-validation';\nnew TraceRun('lease', 1);\n",
    )?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, CLEAN_EXIT, "{stdout}");
    Ok(())
}

#[test]
fn a_typescript_emitter_without_a_trace_run_fails() -> Result<()> {
    let root = tempfile::tempdir()?;
    typescript_lease_repo(root.path())?;
    write(
        root.path(),
        "packages/lease/src/lease.test.ts",
        &TS_TEST.replace("new TraceRun(", "makeRun("),
    )?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, FINDINGS_EXIT, "{stdout}");
    assert!(
        stdout.contains("no test writes traces for Lease"),
        "{stdout}"
    );
    Ok(())
}

#[test]
fn a_typescript_emitter_missing_an_event_fails() -> Result<()> {
    let root = tempfile::tempdir()?;
    typescript_lease_repo(root.path())?;
    write(
        root.path(),
        "packages/lease/src/lease.test.ts",
        &TS_TEST.replace("'Drop'", "'Release'"),
    )?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, FINDINGS_EXIT, "{stdout}");
    assert!(stdout.contains("event \"Drop\""), "{stdout}");
    Ok(())
}

#[test]
fn a_repository_without_trace_specs_passes() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        "models/Lease/Lease.tla",
        "---- MODULE Lease ----\n====\n",
    )?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, CLEAN_EXIT, "{stdout}");
    Ok(())
}

#[test]
fn the_baukit_models_pass() -> Result<()> {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("cli has a parent")?
        .to_path_buf();
    let (code, stdout) = check(&repo)?;
    assert_eq!(code, CLEAN_EXIT, "{stdout}");
    Ok(())
}

#[test]
fn an_emitted_event_the_trace_spec_does_not_match_fails() -> Result<()> {
    let root = tempfile::tempdir()?;
    lease_repo(root.path())?;
    let emitter = EMITTER.replace(
        "}\n",
        "    trace_event!(sink, model: MODEL, node: \"n\", event: \"Steal\", args: {}, state: {});\n}\n",
    );
    write(root.path(), "crates/lease/src/lib.rs", &emitter)?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, FINDINGS_EXIT, "{stdout}");
    assert!(stdout.contains("crates/lease/src/lib.rs:5:"), "{stdout}");
    assert!(
        stdout.contains("Lease event \"Steal\" is emitted but no IsEvent"),
        "{stdout}"
    );
    Ok(())
}

const MAIN_SPEC: &str = "---- MODULE Lease ----\nGrab ==\n    /\\ held' = TRUE\n\nDrop ==\n    /\\ held' = FALSE\n\nExpire ==\n    /\\ held' = FALSE\n\nNext == Grab \\/ Drop \\/ Expire\n====\n";
const MAPPED_SPEC: &str = "---- MODULE LeaseTrace ----\nIsGrab ==\n    /\\ IsEvent(\"Grab\")\n    /\\ Grab\nIsDrop ==\n    /\\ IsEvent(\"Drop\")\n    /\\ Drop\n====\n";

#[test]
fn a_next_action_without_a_mapping_fails() -> Result<()> {
    let root = tempfile::tempdir()?;
    lease_repo(root.path())?;
    write(root.path(), "models/Lease/Lease.tla", MAIN_SPEC)?;
    write(root.path(), "models/Lease/LeaseTrace.tla", MAPPED_SPEC)?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, FINDINGS_EXIT, "{stdout}");
    assert!(stdout.contains("models/Lease/Lease.tla:8:"), "{stdout}");
    assert!(stdout.contains("action Expire of Next"), "{stdout}");
    assert!(!stdout.contains("action Grab"), "{stdout}");
    Ok(())
}

#[test]
fn a_next_action_marked_not_observed_passes() -> Result<()> {
    let root = tempfile::tempdir()?;
    lease_repo(root.path())?;
    let spec = MAIN_SPEC.replace(
        "Expire ==",
        "\\* trace: not observed (time passes the lease)\nExpire ==",
    );
    write(root.path(), "models/Lease/Lease.tla", &spec)?;
    write(root.path(), "models/Lease/LeaseTrace.tla", MAPPED_SPEC)?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, CLEAN_EXIT, "{stdout}");
    Ok(())
}
