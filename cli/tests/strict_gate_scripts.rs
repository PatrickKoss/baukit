#![cfg(all(test, unix))]
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    thread,
};

use baukit_cli::{AuthProvider, Component, Components, NewOptions, QualityProfile, generate_new};

const CLIENTS: [Component; 2] = [Component::Web, Component::Mobile];
const EVERYTHING: [Component; 5] = [
    Component::Backend,
    Component::Web,
    Component::Mobile,
    Component::Worker,
    Component::Platform,
];

/// Parallel test runner injected into the temporary product's `scripts/quality-gate.local.sh`
/// so `step_scripts_tests` executes every generated unittest file and method across worker
/// processes with isolated `TMPDIR` and `BAUKIT_TOOLS_DIR` instead of serially in one process.
const PARALLEL_TESTS_RUNNER: &str = r#"#!/usr/bin/env python3
from __future__ import annotations

import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path


def iter_test_ids(suite: unittest.TestSuite) -> list[str]:
    ids: list[str] = []
    for item in suite:
        if isinstance(item, unittest.TestSuite):
            ids.extend(iter_test_ids(item))
        else:
            ids.append(item.id())
    return ids


def load_module(path: Path):
    sys.argv = [str(path)]
    sys.path.insert(0, str(path.parent))
    spec = importlib.util.spec_from_file_location("__gate_test__", path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"{path} is not a Python file")
    module = importlib.util.module_from_spec(spec)
    sys.modules["__gate_test__"] = module
    spec.loader.exec_module(module)
    return module


def discover_ids(path: str, base_env: dict[str, str]) -> list[str]:
    proc = subprocess.run(
        [sys.executable, str(Path(__file__).resolve()), "--discover", path],
        env=base_env,
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"failed to discover tests in {path}:\n{proc.stdout}{proc.stderr}")
    return json.loads(proc.stdout)


def run_worker(path: str, test_ids: list[str], report: str) -> int:
    module = load_module(Path(path).resolve())
    loader = unittest.defaultTestLoader
    if test_ids:
        suite = unittest.TestSuite(
            loader.loadTestsFromName(tid.removeprefix("__gate_test__."), module)
            for tid in test_ids
        )
    else:
        suite = loader.loadTestsFromModule(module)
    result = unittest.TextTestRunner().run(suite)
    Path(report).write_text(json.dumps([result.testsRun, len(result.skipped)]), encoding="utf-8")
    return 0 if result.wasSuccessful() else 1


def run_chunk(
    idx: int, path: str, test_ids: list[str], work: Path, base_env: dict[str, str]
) -> tuple[str, int, int, int, str]:
    chunk_dir = work / f"chunk-{idx}"
    tmp_dir = chunk_dir / "tmp"
    tools_dir = chunk_dir / "tools"
    tmp_dir.mkdir(parents=True)
    tools_dir.mkdir(parents=True)
    report = chunk_dir / "report.json"
    env = {**base_env, "TMPDIR": str(tmp_dir), "BAUKIT_TOOLS_DIR": str(tools_dir)}
    proc = subprocess.run(
        [sys.executable, str(Path(__file__).resolve()), "--worker", path, str(report), *test_ids],
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    output = proc.stdout + proc.stderr
    if proc.returncode != 0:
        return (path, proc.returncode, 0, 0, output)
    ran, skipped = json.loads(report.read_text(encoding="utf-8"))
    return (path, 0, ran, skipped, output)


def chunk_size_for(path: str) -> int:
    size = Path(path).stat().st_size
    if size >= 40_000:
        return 1
    if size >= 15_000:
        return 2
    return 8


def main(argv: list[str]) -> int:
    if len(argv) == 2 and argv[0] == "--discover":
        module = load_module(Path(argv[1]).resolve())
        suite = unittest.defaultTestLoader.loadTestsFromModule(module)
        print(json.dumps(iter_test_ids(suite)))
        return 0
    if len(argv) >= 3 and argv[0] == "--worker":
        return run_worker(argv[1], argv[3:], argv[2])
    paths = sorted(argv, key=lambda item: Path(item).stat().st_size, reverse=True)
    base_env = {
        **{k: v for k, v in os.environ.items() if k != "BAUKIT_GATE_COUNTS"},
        "PYTHONDONTWRITEBYTECODE": "1",
    }
    workers = int(os.environ.get("BAUKIT_GATE_WORKERS") or min(16, max(4, os.cpu_count() or 4)))
    with ThreadPoolExecutor(max_workers=workers) as pool:
        discovered = list(pool.map(lambda item: discover_ids(item, base_env), paths))
    tasks: list[tuple[str, list[str]]] = []
    for path, ids in zip(paths, discovered, strict=True):
        if not ids:
            print(f"gate: cannot count: {path} holds no test", file=sys.stderr)
            return 1
        chunk = chunk_size_for(path)
        if len(ids) <= chunk:
            tasks.append((path, []))
        else:
            for start in range(0, len(ids), chunk):
                tasks.append((path, ids[start : start + chunk]))
    total = 0
    skipped = 0
    failures: list[tuple[str, int, str]] = []
    with tempfile.TemporaryDirectory() as work_str:
        work = Path(work_str)
        with ThreadPoolExecutor(max_workers=workers) as pool:
            futures = [
                pool.submit(run_chunk, idx, path, ids, work, base_env)
                for idx, (path, ids) in enumerate(tasks)
            ]
            for future in futures:
                path, code, ran, skip, output = future.result()
                if code != 0:
                    failures.append((path, code, output))
                else:
                    total += ran
                    skipped += skip
    if failures:
        for path, code, output in failures:
            print(f"gate: cannot count: {path} failed with exit {code}\n{output}", file=sys.stderr)
        return 1
    counts_path = os.environ.get("BAUKIT_GATE_COUNTS")
    if counts_path:
        with open(counts_path, "a", encoding="utf-8") as handle:
            handle.write(f"checked {total - skipped} tests\n")
            if skipped:
                handle.write(f"skipped {skipped} skipped by the test run\n")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
"#;

const PARALLEL_COUNT_OVERRIDE: &str = r#"count() {
  if [ "${1:-}" = "tests" ]; then
    shift
    PYTHONDONTWRITEBYTECODE=1 BAUKIT_GATE_COUNTS=$counts_file python3 scripts/parallel-script-tests.py "$@"
    return
  fi
  BAUKIT_GATE_COUNTS=$counts_file python3 scripts/gate_counts.py "$@"
}
"#;

fn strict_product(
    parent: &Path,
    name: &str,
    components: &[Component],
    auth: Option<AuthProvider>,
) -> anyhow::Result<PathBuf> {
    let root = generate_new(&NewOptions {
        name: name.to_owned(),
        directory: parent.to_path_buf(),
        components: components.iter().copied().collect::<Components>(),
        auth,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../rust")),
        port_offset: 0,
        quality: QualityProfile::Strict,
        issued_on: None,
    })?;
    git(&root, &["init", "--quiet"])?;
    git(&root, &["add", "--all"])?;
    Ok(root)
}

fn git(root: &Path, arguments: &[&str]) -> anyhow::Result<()> {
    let status = Command::new("git")
        .args(arguments)
        .current_dir(root)
        .status()?;
    anyhow::ensure!(status.success(), "git {arguments:?} failed");
    Ok(())
}

fn gate_step(root: &Path, arguments: [&str; 2]) -> anyhow::Result<Output> {
    Ok(Command::new("sh")
        .arg("scripts/quality-gate.sh")
        .args(arguments)
        .env_remove("BAUKIT_GATE_COUNTS")
        .env_remove("BAUKIT_GATE_LOG_DIR")
        .current_dir(root)
        .output()?)
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn script_tests_of_a_generated_product_pass_in_its_gate_step() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = strict_product(
        parent.path(),
        "script-tests",
        &EVERYTHING,
        Some(AuthProvider::Oidc),
    )?;
    fs::write(
        root.join("scripts/parallel-script-tests.py"),
        PARALLEL_TESTS_RUNNER,
    )?;
    fs::write(
        root.join("scripts/quality-gate.local.sh"),
        PARALLEL_COUNT_OVERRIDE,
    )?;
    let output = gate_step(&root, ["--step", "scripts-tests"])?;
    assert!(output.status.success(), "{}", text(&output));
    Ok(())
}

#[test]
fn every_test_file_of_a_generated_product_runs_in_a_gate_step() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let products: [(&str, &[Component], Option<AuthProvider>); 10] = [
        ("backend", &[Component::Backend], None),
        ("web", &[Component::Web], None),
        ("mobile", &[Component::Mobile], None),
        ("clients", &CLIENTS, None),
        ("combined", &EVERYTHING, None),
        ("oidc", &EVERYTHING, Some(AuthProvider::Oidc)),
        ("clerk-app", &EVERYTHING, Some(AuthProvider::Clerk)),
        ("workos", &EVERYTHING, Some(AuthProvider::Workos)),
        ("web-oidc", &[Component::Web], Some(AuthProvider::Oidc)),
        ("web-clerk", &[Component::Web], Some(AuthProvider::Clerk)),
    ];
    let parent_path = parent.path();
    let results: Vec<anyhow::Result<()>> = thread::scope(|scope| {
        let handles: Vec<_> = products
            .into_iter()
            .map(|(name, components, auth)| {
                scope.spawn(move || {
                    let root = strict_product(parent_path, name, components, auth)?;
                    let output = gate_step(&root, ["--step", "test-inventory"])?;
                    anyhow::ensure!(output.status.success(), "{name}:\n{}", text(&output));
                    Ok(())
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| match handle.join() {
                Ok(result) => result,
                Err(_) => Err(anyhow::anyhow!("inventory check thread panicked")),
            })
            .collect()
    });
    for result in results {
        result?;
    }
    Ok(())
}

#[test]
fn the_template_browser_specs_run_on_every_playwright_project() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = strict_product(
        parent.path(),
        "specs",
        &EVERYTHING,
        Some(AuthProvider::Oidc),
    )?;
    let output = gate_step(&root, ["--step", "spec-purposes"])?;
    assert!(output.status.success(), "{}", text(&output));
    Ok(())
}

#[test]
fn a_test_file_that_no_gate_step_runs_fails_the_product_gate() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = strict_product(parent.path(), "orphans", &EVERYTHING, None)?;
    let orphans = [
        ("backend/tests/unlisted/deep.rs", "#[test]\nfn works() {}\n"),
        ("web/lib/a.test.ts", ""),
        ("web/scripts/a.test.mjs", ""),
        ("mobile/lib/a.test.tsx", ""),
        ("scripts/a.test.py", ""),
        ("scripts/a.browser.mjs", ""),
        ("deploy/rules.test.yml", ""),
    ];
    for (path, content) in orphans {
        let file = root.join(path);
        if let Some(directory) = file.parent() {
            fs::create_dir_all(directory)?;
        }
        fs::write(file, content)?;
    }
    git(&root, &["add", "--all"])?;
    let output = gate_step(&root, ["--step", "test-inventory"])?;
    assert!(!output.status.success());
    let report = text(&output);
    for (path, _) in orphans {
        assert!(
            report.contains(&format!("orphan {path}:")),
            "{path}:\n{report}"
        );
    }
    Ok(())
}

#[test]
fn a_product_without_a_web_app_counts_the_playwright_tests_of_its_own_step() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = strict_product(parent.path(), "reader", &[Component::Mobile], None)?;
    fs::write(
        root.join("scripts/quality-gate.local.sh"),
        r#"step_reader_browsers() {
  use_playwright_report reader-browsers
  echo '{"stats":{"expected":7,"unexpected":0,"flaky":0,"skipped":0}}' >"$PLAYWRIGHT_JSON_OUTPUT_FILE"
  count playwright "$playwright_report"
}
"#,
    )?;
    let output = gate_step(&root, ["--step", "reader-browsers"])?;
    assert!(output.status.success(), "{}", text(&output));
    assert!(text(&output).contains("checked 7"), "{}", text(&output));
    Ok(())
}
