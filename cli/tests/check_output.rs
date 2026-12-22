//! Pins what people and agents read from the CLI: `baukit check` findings, error output, and the
//! step selection `scripts/ci-gate.sh --plan` prints. The snapshots live in
//! `tests/snapshots/output/`; temporary paths and host-specific plan lines are redacted.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use anyhow::{Context, Result, ensure};

const TEMP_ROOT: &str = "[root]";
const HOST_PLAN_LINES: [&str; 5] = [
    "gate: cache: ",
    "gate: costs: ",
    "gate: workers: ",
    "gate: admission: ",
    "gate: remote: ",
];
const GATE_FILES: [&str; 4] = [
    "scripts",
    "mise.toml",
    "templates/common/scripts",
    "templates/common/__strict__/scripts",
];

fn snapshot_settings(root: &Path) -> insta::Settings {
    let mut settings = insta::Settings::clone_current();
    settings.set_snapshot_path("snapshots/output");
    settings.set_prepend_module_to_snapshot(false);
    let escaped = regex::escape(&root.display().to_string());
    settings.add_filter(&escaped, TEMP_ROOT);
    settings
}

fn run(command: &mut Command) -> Result<String> {
    let Output {
        status,
        stdout,
        stderr,
    } = command.output()?;
    let code = status
        .code()
        .context("the command was killed by a signal")?;
    Ok(format!(
        "exit: {code}\n--- stdout\n{}--- stderr\n{}",
        String::from_utf8(stdout)?,
        String::from_utf8(stderr)?
    ))
}

fn baukit(root: &Path, args: &[&str]) -> Result<String> {
    run(Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(args)
        .current_dir(root))
}

fn write(root: &Path, path: &str, content: &str) -> Result<()> {
    let file = root.join(path);
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(file, content)?;
    Ok(())
}

#[test]
fn check_findings() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(root.path(), "src/big.rs", &"x\n".repeat(1001))?;
    write(
        root.path(),
        "src/lib.rs",
        "#[allow(dead_code)]\nfn a() {}\n",
    )?;
    write(root.path(), "CLAUDE.md", "# Product\n")?;
    let root_text = root.path().display().to_string();
    let output = baukit(
        root.path(),
        &[
            "check",
            "file-size",
            "suppressions",
            "agent-docs",
            "--root",
            &root_text,
        ],
    )?;
    snapshot_settings(root.path()).bind(|| insta::assert_snapshot!(output));
    Ok(())
}

/// A product reads the clock in its domain, in its Postgres adapter, and behind a suppression
/// without a reason: only the adapter passes.
#[test]
fn check_ambient_time_rng() -> Result<()> {
    let root = tempfile::tempdir()?;
    let now = "pub fn now() -> jiff::Timestamp {\n    jiff::Timestamp::now()\n}\n";
    write(root.path(), "backend/crates/shop-domain/src/lib.rs", now)?;
    write(root.path(), "backend/crates/shop-postgres/src/lib.rs", now)?;
    write(
        root.path(),
        "backend/crates/shop-services/src/lib.rs",
        "pub fn seed() -> u64 {\n    // ast-grep-ignore: rust-ambient-time-rng\n    rand::random_from(rand::rng())\n}\n",
    )?;
    let root_text = root.path().display().to_string();
    let output = baukit(root.path(), &["check", "patterns", "--root", &root_text])?;
    snapshot_settings(root.path()).bind(|| insta::assert_snapshot!(output));
    Ok(())
}

/// A product declares its bank client crate an adapter and keeps a fake bank server outside
/// `backend/crates`: only the services crate fails. An entry that names no crate, has no reason or
/// is not needed is an error.
#[test]
fn check_ambient_time_rng_adapter_crates() -> Result<()> {
    let root = tempfile::tempdir()?;
    let now = "pub fn now() -> jiff::Timestamp {\n    jiff::Timestamp::now()\n}\n";
    write(root.path(), "backend/crates/app-banking/src/lib.rs", now)?;
    write(root.path(), "backend/crates/app-services/src/lib.rs", now)?;
    write(root.path(), "backend/crates/app-domain/src/lib.rs", "")?;
    write(root.path(), "infra/fake-bank/src/main.rs", now)?;
    let root_text = root.path().display().to_string();
    write(
        root.path(),
        "baukit-check.toml",
        "[patterns.adapter-crates]\napp-banking = \"Speaks the protocol of the bank.\"\n",
    )?;
    let declared = baukit(root.path(), &["check", "patterns", "--root", &root_text])?;
    write(
        root.path(),
        "baukit-check.toml",
        "[patterns.adapter-crates]\napp-bank = \"No crate.\"\napp-banking = \" \"\napp-domain = \"Reads no clock.\"\n",
    )?;
    let wrong = baukit(root.path(), &["check", "patterns", "--root", &root_text])?;
    let output = format!("## declared\n{declared}\n## wrong entries\n{wrong}");
    snapshot_settings(root.path()).bind(|| insta::assert_snapshot!(output));
    Ok(())
}

/// A catalog table is listed with a reason and passes. A tenant table, a table without a reason and
/// an entry that no query needs fail.
#[test]
fn check_sql_global_tables() -> Result<()> {
    let root = tempfile::tempdir()?;
    let find = |table: &str| {
        format!(
            "pub fn find(id: Uuid) -> Query {{\n    query(\"SELECT name FROM {table} WHERE id = $1\").bind(id)\n}}\n"
        )
    };
    for table in ["countries", "currencies", "notes"] {
        write(
            root.path(),
            &format!("backend/crates/app-postgres/src/{table}.rs"),
            &find(table),
        )?;
    }
    write(
        root.path(),
        "baukit-check.toml",
        "[patterns.global-tables]\ncountries = \"Reference data that every account reads.\"\ncurrencies = \" \"\nlanguages = \"Reference data that every account reads.\"\n",
    )?;
    let root_text = root.path().display().to_string();
    let output = baukit(root.path(), &["check", "patterns", "--root", &root_text])?;
    snapshot_settings(root.path()).bind(|| insta::assert_snapshot!(output));
    Ok(())
}

/// An adapter crate reads a SQLite file: the query passes in `sqlite.rs` and fails in `grype.rs`.
#[test]
fn check_raw_db_sqlite_module() -> Result<()> {
    let root = tempfile::tempdir()?;
    let query = "pub fn check() {\n    sqlx::query_scalar(\"PRAGMA quick_check\");\n}\n";
    for module in [
        "grype.rs",
        "sqlite.rs",
        "sqlite_archive.rs",
        "sqlite/archive.rs",
    ] {
        write(
            root.path(),
            &format!("backend/crates/app-integrations/src/{module}"),
            query,
        )?;
    }
    let root_text = root.path().display().to_string();
    let output = baukit(root.path(), &["check", "patterns", "--root", &root_text])?;
    snapshot_settings(root.path()).bind(|| insta::assert_snapshot!(output));
    Ok(())
}

#[test]
fn check_raw_db_pool_outside_product_code() -> Result<()> {
    let root = tempfile::tempdir()?;
    let pool = "pub async fn open() {\n    sqlx::PgPool::connect(URL).await;\n}\n";
    for file in [
        "backend/crates/app-bin/src/bin/seed.rs",
        "backend/crates/app-bin/src/import_tests/retention.rs",
        "scripts/registration.rs",
    ] {
        write(root.path(), file, pool)?;
    }
    let root_text = root.path().display().to_string();
    let output = baukit(root.path(), &["check", "patterns", "--root", &root_text])?;
    snapshot_settings(root.path()).bind(|| insta::assert_snapshot!(output));
    Ok(())
}

#[test]
fn check_errors() -> Result<()> {
    let root = tempfile::tempdir()?;
    let root_text = root.path().display().to_string();
    let unknown_rule = baukit(root.path(), &["check", "nope", "--root", &root_text])?;
    write(
        root.path(),
        "baukit-check.toml",
        "[file_size]\nrust-max-lines = 2000\n",
    )?;
    let raised_limit = baukit(root.path(), &["check", "file-size", "--root", &root_text])?;
    let unknown_flag = baukit(root.path(), &["check", "--no-such-flag"])?;
    let output = format!(
        "## unknown rule\n{unknown_rule}\n## raised limit\n{raised_limit}\n## unknown flag\n{unknown_flag}"
    );
    snapshot_settings(root.path()).bind(|| insta::assert_snapshot!(output));
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    if from.is_file() {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(from, to).with_context(|| format!("copy {}", from.display()))?;
        return Ok(());
    }
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_name() == "__pycache__" {
            continue;
        }
        copy_tree(&entry.path(), &to.join(entry.file_name()))?;
    }
    Ok(())
}

fn git(root: &Path, args: &[&str]) -> Result<()> {
    let status = Command::new("git")
        .args([
            "-c",
            "user.name=snapshot",
            "-c",
            "user.email=snapshot@example.invalid",
        ])
        .args(args)
        .current_dir(root)
        .status()?;
    ensure!(status.success(), "git {args:?} failed");
    Ok(())
}

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// Copies the gate into a scratch repository, commits it, and changes a docs page and a crate
/// source file, so the plan depends only on `scripts/ci-gate.toml` and the gate code. The run
/// drops `BAUKIT_*` variables so a surrounding gate run does not change the selection.
#[test]
fn gate_plan_for_a_docs_and_crate_change() -> Result<()> {
    let root = tempfile::tempdir()?;
    for path in GATE_FILES {
        copy_tree(&repository_root().join(path), &root.path().join(path))?;
    }
    git(root.path(), &["init", "--quiet"])?;
    git(root.path(), &["add", "--all"])?;
    git(root.path(), &["commit", "--quiet", "--message", "gate"])?;
    write(root.path(), "docs/guide/page.md", "# Page\n")?;
    write(
        root.path(),
        "rust/crates/baukit-core/src/lib.rs",
        "pub fn changed() {}\n",
    )?;
    git(root.path(), &["add", "--all"])?;

    let mut command = Command::new("sh");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("BAUKIT_") {
            command.env_remove(name);
        }
    }
    let plan = run(command
        .args(["scripts/ci-gate.sh", "--plan", "--affected", "HEAD"])
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .current_dir(root.path()))?;
    let selection: String = plan
        .lines()
        .filter(|line| {
            !HOST_PLAN_LINES
                .iter()
                .any(|prefix| line.starts_with(prefix))
        })
        .map(|line| format!("{line}\n"))
        .collect();
    snapshot_settings(root.path()).bind(|| insta::assert_snapshot!(selection));
    Ok(())
}
