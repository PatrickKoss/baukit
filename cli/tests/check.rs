use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use anyhow::{Context, Result, ensure};
use baukit_cli::{AuthProvider, Component, QualityProfile, generate_new};

use crate::snapshot_flavors::snapshot_flavors;

const FINDINGS_EXIT: i32 = 1;
const USAGE_EXIT: i32 = 2;

fn baukit_check(root: &Path, args: &[&str]) -> Result<(i32, String)> {
    let Output {
        status,
        stdout,
        stderr,
    } = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .arg("check")
        .args(args)
        .arg("--root")
        .arg(root)
        .output()?;
    let code = status
        .code()
        .context("baukit check was killed by a signal")?;
    let mut text = String::from_utf8(stdout)?;
    text.push_str(&String::from_utf8(stderr)?);
    Ok((code, text))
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
fn clean_tree_exits_zero_with_a_summary_per_rule() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(root.path(), "src/lib.rs", "pub fn ok() {}\n")?;
    let (code, output) = baukit_check(root.path(), &["file-size", "suppressions"])?;
    ensure!(code == 0, "{output}");
    assert_eq!(output, "file-size: ok\nsuppressions: ok\n");
    Ok(())
}

#[test]
fn a_relative_root_outside_a_repository_reports_what_the_absolute_root_reports() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        "backend/Cargo.toml",
        "[package]\nname = \"app\"\n",
    )?;
    write(root.path(), "backend/src/lib.rs", &"\n".repeat(1001))?;
    write(root.path(), "backend/src/unused.rs", "")?;
    write(root.path(), "backend/src/stale/unused.rs", "")?;
    write(root.path(), ".gitignore", "stale/\n")?;
    let rules = ["file-size", "test-programs"];
    let (code, absolute) = baukit_check(root.path(), &rules)?;
    ensure!(code == FINDINGS_EXIT, "{absolute}");
    assert!(absolute.contains("backend/src/unused.rs"), "{absolute}");
    for (directory, relative) in [(".", "."), ("backend", "..")] {
        let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
            .current_dir(root.path().join(directory))
            .arg("check")
            .args(rules)
            .args(["--root", relative])
            .output()?;
        assert_eq!(
            String::from_utf8(output.stdout)?,
            absolute,
            "--root {relative}: {}",
            String::from_utf8(output.stderr)?
        );
    }
    Ok(())
}

#[test]
fn findings_exit_one_with_one_line_each() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(root.path(), "src/big.rs", &"x\n".repeat(1001))?;
    write(
        root.path(),
        "src/lib.rs",
        "#[allow(dead_code)]\nfn a() {}\n",
    )?;
    let (code, output) = baukit_check(root.path(), &["file-size", "suppressions"])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    assert_eq!(
        output,
        [
            "file-size: src/big.rs: 1001 lines exceeds the limit of 1000; split the file",
            "suppressions: src/lib.rs:1: `#[allow]` without `reason = \"...\"`",
            "suppressions: baukit-check.toml: rust-allow count 1 exceeds max 0; remove suppressions instead of raising the max",
            "file-size: 1 finding",
            "suppressions: 2 findings",
            "",
        ]
        .join("\n")
    );
    Ok(())
}

#[test]
fn unknown_rule_and_invalid_config_exit_two() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (code, output) = baukit_check(root.path(), &["nope"])?;
    ensure!(code == USAGE_EXIT, "{output}");
    assert!(output.contains("unknown rule `nope`"), "{output}");

    write(
        root.path(),
        "baukit-check.toml",
        "[file_size]\nrust-max-lines = 2000\n",
    )?;
    let (code, output) = baukit_check(root.path(), &["file-size"])?;
    ensure!(code == USAGE_EXIT, "{output}");
    assert!(output.contains("may only be lowered"), "{output}");
    Ok(())
}

#[test]
fn a_run_ends_with_the_number_of_waivers() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(root.path(), "baukit.toml", "schema_version = 1\n")?;
    write(root.path(), "docs/README.md", "# Docs\n")?;
    write(root.path(), "docs/orphan.md", "# Orphan\n")?;
    write(
        root.path(),
        "baukit-check.toml",
        "[[docs.waivers]]\npath = \"docs/orphan.md\"\nkind = \"unindexed\"\nreason = \"The release script reads it.\"\n",
    )?;
    let (code, output) = baukit_check(root.path(), &["docs", "file-size"])?;
    ensure!(code == 0, "{output}");
    assert_eq!(output, "file-size: ok\ndocs: ok\ndocs: 1 waived\n");
    Ok(())
}

#[test]
fn agent_docs_fix_makes_the_tree_pass() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(root.path(), "CLAUDE.md", "# Product\n")?;
    let (code, output) = baukit_check(root.path(), &["agent-docs"])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    for skill in ["baukit-threat-model", "baukit-security-testing"] {
        for folder in [".claude/skills", ".agents/skills"] {
            write(
                root.path(),
                &format!("{folder}/{skill}/SKILL.md"),
                "# Skill\n",
            )?;
        }
    }
    let (code, output) = baukit_check(root.path(), &["agent-docs", "--fix"])?;
    ensure!(code == 0, "{output}");
    assert_eq!(output, "agent-docs: ok\n");
    let agents = fs::read_link(root.path().join("AGENTS.md"))?;
    assert_eq!(agents, PathBuf::from("CLAUDE.md"));
    Ok(())
}

#[test]
fn agent_docs_fix_refuses_a_differing_agents_md() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(root.path(), "CLAUDE.md", "# Product\n")?;
    write(root.path(), "AGENTS.md", "# Other\n")?;
    let (code, output) = baukit_check(root.path(), &["agent-docs", "--fix"])?;
    ensure!(code == USAGE_EXIT, "{output}");
    assert!(output.contains("differs from CLAUDE.md"), "{output}");
    assert_eq!(
        fs::read_to_string(root.path().join("CLAUDE.md"))?,
        "# Product\n"
    );
    Ok(())
}

#[test]
fn patterns_fail_on_errors_and_unexplained_suppressions() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        "web/src/cast.ts",
        "export const value = input as unknown as string;\n",
    )?;
    write(
        root.path(),
        "vendor/x/cast.ts",
        "export const value = input as unknown as string;\n",
    )?;
    write(
        root.path(),
        "web/src/ignored.ts",
        "// ast-grep-ignore: ts-double-cast\nexport const other = input as unknown as number;\n",
    )?;
    let (code, output) = baukit_check(root.path(), &["patterns"])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    assert!(
        output.contains("patterns: web/src/cast.ts:1: ts-double-cast: "),
        "{output}"
    );
    assert!(
        output.contains("patterns: web/src/ignored.ts:1: `ast-grep-ignore` without ` -- reason`"),
        "{output}"
    );
    assert!(!output.contains("vendor/"), "{output}");
    assert!(output.ends_with("patterns: 2 findings\n"), "{output}");
    Ok(())
}

#[test]
fn patterns_find_a_worker_that_takes_over_open_tabs() -> Result<()> {
    let root = tempfile::tempdir()?;
    let taking_over = "self.addEventListener('install', () => self.skipWaiting());\n";
    write(root.path(), "web/public/sw.js", taking_over)?;
    write(root.path(), "web/src/sw.ts", taking_over)?;
    write(
        root.path(),
        "mobile/public/sw.js",
        "self.addEventListener('message', () => self.skipWaiting());\n",
    )?;
    let ignore = "// ast-grep-ignore: js-skip-waiting";
    write(
        root.path(),
        "kiosk/sw.js",
        &format!("{ignore} -- a kiosk has one tab\n{taking_over}"),
    )?;
    write(
        root.path(),
        "kiosk/worker.mjs",
        &format!("{ignore}\n{taking_over}"),
    )?;
    let (code, output) = baukit_check(root.path(), &["patterns"])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    for finding in [
        "web/public/sw.js:1: js-skip-waiting: ",
        "web/src/sw.ts:1: ts-skip-waiting: ",
        "kiosk/worker.mjs:1: `ast-grep-ignore` without ` -- reason`",
    ] {
        assert!(output.contains(&format!("patterns: {finding}")), "{output}");
    }
    assert!(output.ends_with("patterns: 3 findings\n"), "{output}");
    Ok(())
}

#[test]
fn patterns_find_a_limited_lock_in_a_subquery_of_rust_and_sql_files() -> Result<()> {
    let root = tempfile::tempdir()?;
    let batch = "SELECT id FROM notes ORDER BY id LIMIT 100 FOR UPDATE SKIP LOCKED";
    write(
        root.path(),
        "backend/crates/app-postgres/src/notes.rs",
        &format!(
            "pub const PURGE: &str = \"DELETE FROM notes WHERE id IN ({batch})\";\n\
             pub const RIGHT: &str = \"DELETE FROM notes WHERE id = ANY(ARRAY({batch}))\";\n"
        ),
    )?;
    write(
        root.path(),
        "backend/sql/purge.sql",
        &format!(
            "-- DELETE FROM notes WHERE id IN ({batch})\n\
             /* two\nlines */\n\
             WITH batch AS MATERIALIZED ({batch}) DELETE FROM notes WHERE id IN (SELECT id FROM batch);\n\
             DELETE FROM notes\nWHERE id IN (\n  -- oldest first\n  {batch}\n);\n"
        ),
    )?;
    let (code, output) = baukit_check(root.path(), &["patterns"])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    for place in [
        "backend/crates/app-postgres/src/notes.rs:1",
        "backend/sql/purge.sql:5",
    ] {
        assert!(
            output.contains(&format!(
                "patterns: {place}: rust-sql-limited-lock-in-subquery: "
            )),
            "{output}"
        );
    }
    assert!(output.contains("AS MATERIALIZED"), "{output}");
    assert!(output.ends_with("patterns: 2 findings\n"), "{output}");
    Ok(())
}

#[test]
fn suppressions_update_rewrites_the_max_downward() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        "baukit-check.toml",
        "[suppressions.max]\nrust-expect = 5\n",
    )?;
    write(
        root.path(),
        "src/lib.rs",
        "#[expect(dead_code, reason = \"kept for the doc example\")]\nfn a() {}\n",
    )?;
    let (code, output) = baukit_check(root.path(), &["suppressions"])?;
    ensure!(code == 0, "{output}");
    assert!(output.contains("lower max to 1"), "{output}");
    let (code, output) = baukit_check(root.path(), &["suppressions", "--update"])?;
    ensure!(code == 0, "{output}");
    assert_eq!(
        fs::read_to_string(root.path().join("baukit-check.toml"))?,
        "[suppressions.max]\nrust-expect = 1\n"
    );
    Ok(())
}

#[test]
fn baukit_repository_passes_its_own_checks() -> Result<()> {
    let repository = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let (code, output) = baukit_check(&repository, &["file-size", "suppressions", "agent-docs"])?;
    ensure!(code == 0, "{output}");
    assert!(
        output.ends_with("file-size: ok\nsuppressions: ok\nagent-docs: ok\n"),
        "{output}"
    );
    Ok(())
}

#[test]
fn gitignored_paths_are_skipped_by_every_rule() -> Result<()> {
    let root = tempfile::tempdir()?;
    let init = Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(root.path())
        .status()?;
    ensure!(init.success(), "git init failed");
    write(root.path(), ".gitignore", "target-msrv/\n")?;
    write(root.path(), "deploy/.gitignore", ".local-state/\n")?;
    for directory in ["target-msrv/debug/out", "deploy/.local-state/snapshot"] {
        write(
            root.path(),
            &format!("{directory}/big.rs"),
            &"x\n".repeat(2000),
        )?;
        write(
            root.path(),
            &format!("{directory}/allow.rs"),
            "#[allow(x)]\nfn a() {}\n",
        )?;
        write(
            root.path(),
            &format!("{directory}/cast.ts"),
            "export const v = i as unknown as string;\n",
        )?;
        write(
            root.path(),
            &format!("{directory}/Cargo.toml"),
            "[package]\nname = \"x\"\n",
        )?;
    }
    let (code, output) = baukit_check(
        root.path(),
        &["file-size", "suppressions", "lints", "patterns"],
    )?;
    ensure!(code == 0, "{output}");
    assert_eq!(
        output,
        "lints: ok\nfile-size: ok\nsuppressions: ok\npatterns: ok\n"
    );
    Ok(())
}

#[test]
fn non_git_root_still_skips_build_and_dependency_directories() -> Result<()> {
    let root = tempfile::tempdir()?;
    for directory in ["target/debug", "node_modules/pkg"] {
        write(
            root.path(),
            &format!("{directory}/big.rs"),
            &"x\n".repeat(2000),
        )?;
        write(
            root.path(),
            &format!("{directory}/allow.rs"),
            "#[allow(x)]\n",
        )?;
    }
    let (code, output) = baukit_check(root.path(), &["file-size", "suppressions"])?;
    ensure!(code == 0, "{output}");
    Ok(())
}

#[test]
fn unparsable_cargo_manifest_is_noted_and_skipped() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        "tests/fixtures/broken/Cargo.toml",
        "[package\nname = ",
    )?;
    let (code, output) = baukit_check(root.path(), &["lints"])?;
    ensure!(code == 0, "{output}");
    assert!(
        output.contains("tests/fixtures/broken/Cargo.toml")
            && output.contains("skipped, not a valid Cargo manifest"),
        "{output}"
    );
    Ok(())
}

#[test]
fn unused_noqa_is_a_finding_and_is_not_counted() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        "ruff.toml",
        "[lint]\nselect = [\"E\", \"F\"]\n",
    )?;
    write(
        root.path(),
        "baukit-check.toml",
        "[suppressions.max]\nnoqa = 1\n",
    )?;
    write(
        root.path(),
        "tool.py",
        "import os  # noqa: F401 -- re-exported\nimport json  # noqa: E402 -- dead, nothing precedes this import\njson.dumps({})\n",
    )?;
    let (code, output) = baukit_check(root.path(), &["suppressions"])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    assert_eq!(
        output,
        "suppressions: tool.py:2: unused `# noqa`, remove it (`ruff check --extend-select RUF100 --fix`)\nsuppressions: 1 finding\n"
    );

    write(
        root.path(),
        "tool.py",
        "import os  # noqa: F401 -- re-exported\nimport json\njson.dumps({})\n",
    )?;
    let (code, output) = baukit_check(root.path(), &["suppressions"])?;
    ensure!(code == 0, "{output}");
    assert_eq!(output, "suppressions: ok\n");
    Ok(())
}

#[test]
fn templates_are_not_judged_against_the_checkout_ruff_config() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(root.path(), "ruff.toml", "[lint]\nselect = [\"F\"]\n")?;
    write(
        root.path(),
        "templates/common/ruff.toml",
        "[lint]\nselect = [\"F\", \"S\"]\n",
    )?;
    write(
        root.path(),
        "baukit-check.toml",
        "[suppressions.max]\nnoqa = 1\n",
    )?;
    write(
        root.path(),
        "templates/mobile/qa.py",
        "import subprocess\nsubprocess.run([\"adb\"])  # noqa: S603 -- fixed argv\n",
    )?;
    let (code, output) = baukit_check(root.path(), &["suppressions"])?;
    ensure!(code == 0, "{output}");
    assert_eq!(output, "suppressions: ok\n");
    Ok(())
}

#[test]
fn per_file_ignore_of_unused_noqa_is_a_finding() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        "ruff.toml",
        "[lint]\nselect = [\"F\"]\n[lint.per-file-ignores]\n\"*.py\" = [\"RUF100\"]\n",
    )?;
    let (code, output) = baukit_check(root.path(), &["suppressions"])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    assert!(
        output.contains("suppressions: ruff.toml:4: `per-file-ignores` ignores RUF100"),
        "{output}"
    );
    Ok(())
}

#[test]
fn nested_ruff_config_and_broad_gitleaks_allowlist_are_findings() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        "ruff.toml",
        "[lint]\nselect = [\"E\", \"F\", \"S\"]\n",
    )?;
    write(
        root.path(),
        "animations/ruff.toml",
        "[lint]\nselect = [\"F\", \"E9\"]\n",
    )?;
    write(
        root.path(),
        "tools/ruff.toml",
        "extend = \"../ruff.toml\"\n",
    )?;
    write(
        root.path(),
        ".gitleaks.toml",
        "[[allowlists]]\nregexes = ['''^[a-z_]+$''']\n[[allowlists]]\nregexes = ['''^exact-value$''']\n[[allowlists]]\nregexes = ['''^[a-z_]+$''']\npaths = ['''^fixtures/''']\n",
    )?;
    let (code, output) = baukit_check(root.path(), &["suppressions"])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    assert!(
        output.contains("suppressions: animations/ruff.toml:2: nested ruff config drops rules the root config selects (`E`, `S`)"),
        "{output}"
    );
    assert!(
        output.contains(
            "suppressions: .gitleaks.toml:2: allowlist regex `^[a-z_]+$` matches anywhere"
        ),
        "{output}"
    );
    assert!(output.ends_with("suppressions: 2 findings\n"), "{output}");
    Ok(())
}

#[test]
fn every_generated_test_file_compiles_with_and_without_a_worker() -> Result<()> {
    let parent = tempfile::tempdir()?;
    for (flavor, generated) in snapshot_flavors(parent.path()) {
        for worker in [false, true] {
            if !generated.components.backend() && worker {
                continue;
            }
            let mut options = generated.clone();
            options.components.set(Component::Worker, worker);
            let root = generate_new(&options)?;
            let (code, output) = baukit_check(&root, &["test-programs"])?;
            ensure!(code == 0, "{flavor}, worker {worker}: {output}");
            fs::remove_dir_all(root)?;
        }
    }
    Ok(())
}

#[test]
fn the_docs_of_a_new_product_pass_with_every_sign_in_provider() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let (_, generated) = snapshot_flavors(parent.path())
        .into_iter()
        .find(|(_, options)| options.auth == Some(AuthProvider::Clerk))
        .context("no flavor signs in with Clerk")?;
    for provider in [
        AuthProvider::Oidc,
        AuthProvider::Clerk,
        AuthProvider::Workos,
    ] {
        let mut options = generated.clone();
        options.auth = Some(provider);
        options.quality = QualityProfile::Strict;
        let root = generate_new(&options)?;
        let (code, output) = baukit_check(&root, &["docs"])?;
        ensure!(code == 0, "{provider:?}: {output}");
        fs::remove_dir_all(root)?;
    }
    Ok(())
}
