use std::{fs, path::Path, process::Command};

use anyhow::{Context, Result, ensure};

const FINDINGS_EXIT: i32 = 1;

fn run(root: &Path) -> Result<(i32, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["check", "snapshots", "--root"])
        .arg(root)
        .output()?;
    let code = output.status.code().context("baukit was killed")?;
    Ok((code, String::from_utf8(output.stdout)?))
}

fn write(root: &Path, path: &str, text: &str) -> Result<()> {
    let target = root.join(path);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(target, text)?;
    Ok(())
}

#[test]
fn small_redacted_snapshots_and_ci_scripts_pass() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        "tests/snapshots/a.snap",
        "id: [uuid]\nat: [timestamp]\n",
    )?;
    write(
        root.path(),
        "package.json",
        "{\n  \"scripts\": {\n    \"test\": \"jest --ci\"\n  }\n}\n",
    )?;
    write(
        root.path(),
        "src/parse.test.ts",
        "import { parse } from './parse';\nexpect(parse('x')).toMatchSnapshot();\n",
    )?;
    let (code, output) = run(root.path())?;
    ensure!(code == 0, "{output}");
    assert_eq!(output, "snapshots: ok\n");
    Ok(())
}

#[test]
fn every_violation_is_a_finding() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        "src/__snapshots__/long.snap",
        &"line\n".repeat(201),
    )?;
    write(
        root.path(),
        "tests/snapshots/live.snap",
        "at: 2026-12-11T09:30:00Z\n",
    )?;
    write(
        root.path(),
        "src/card.test.tsx",
        "import { render } from '@testing-library/react';\nexpect(render(<Card />).asFragment()).toMatchSnapshot();\n",
    )?;
    write(
        root.path(),
        "package.json",
        "{\n  \"scripts\": {\n    \"test\": \"jest\"\n  }\n}\n",
    )?;
    let (code, output) = run(root.path())?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    for expected in [
        "src/__snapshots__/long.snap: 201 lines, over 200",
        "tests/snapshots/live.snap:1: holds an ISO timestamp",
        "src/card.test.tsx:2: `toMatchSnapshot()` in a test that renders components",
        "package.json:3: script `test` runs jest without `--ci`",
        "snapshots: 4 findings",
    ] {
        ensure!(output.contains(expected), "missing {expected}:\n{output}");
    }
    Ok(())
}
