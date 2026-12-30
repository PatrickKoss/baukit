use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use baukit_cli::{generate_dockerfile, generate_new};

use crate::snapshot_flavors;

use snapshot_flavors::snapshot_flavors;

const FINDINGS_EXIT: i32 = 1;
const WITH_SIGN_IN: &str = "mcp-remote";
const PROBES: [&str; 2] = ["assert_cross_tenant_denied", "assert_auth_negative_suite"];
const CONFORMANCE: &str = "backend/tests/conformance.rs";

fn check(root: &Path) -> Result<(i32, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["check", "security", "--root"])
        .arg(root)
        .output()?;
    let mut text = String::from_utf8(output.stdout)?;
    text.push_str(&String::from_utf8(output.stderr)?);
    Ok((output.status.code().context("baukit was killed")?, text))
}

fn passes(root: &Path) -> Result<()> {
    let (code, output) = check(root)?;
    ensure!(code == 0, "{}: {output}", root.display());
    Ok(())
}

fn fails_once(root: &Path, expected: &str) -> Result<()> {
    let (code, output) = check(root)?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    ensure!(output.contains(expected), "{output}");
    ensure!(output.contains("security: 1 finding\n"), "{output}");
    Ok(())
}

fn write(root: &Path, path: &str, text: &str) -> Result<()> {
    let file = root.join(path);
    fs::create_dir_all(file.parent().context("a file in a directory")?)?;
    fs::write(file, text)?;
    Ok(())
}

#[test]
fn every_generated_product_passes() -> Result<()> {
    let parent = tempfile::tempdir()?;
    for (_, options) in snapshot_flavors(parent.path()) {
        let root = generate_new(&options)?;
        passes(&root)?;
        fs::remove_dir_all(root)?;
    }
    Ok(())
}

fn generated(flavor: &str, parent: &Path) -> Result<PathBuf> {
    let (_, options) = snapshot_flavors(parent)
        .find(|(name, _)| *name == flavor)
        .with_context(|| format!("no flavor {flavor}"))?;
    generate_new(&options)
}

#[test]
fn a_product_with_sign_in_calls_both_access_probes() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generated(WITH_SIGN_IN, parent.path())?;
    let path = root.join(CONFORMANCE);
    let original = fs::read_to_string(&path)?;
    for probe in PROBES {
        let call = format!("baukit_test::{probe}(");
        ensure!(original.contains(&call), "no {call}");
        let removed = original.replace(&call, &format!("/* {call}) */ skipped("));
        fs::write(&path, removed)?;
        fails_once(&root, "backend/openapi.json: has signed-in routes")?;
        fails_once(&root, &format!("no test calls `baukit_test::{probe}`"))?;
    }
    fs::write(&path, original)?;
    passes(&root)
}

#[test]
fn a_product_with_accounts_searches_its_database_after_an_erasure() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generated(WITH_SIGN_IN, parent.path())?;
    let path = root.join("backend/tests/subject_erasure.rs");
    let original = fs::read_to_string(&path)?;
    ensure!(original.contains("assert_subject_erased("));
    fs::write(
        &path,
        original.replace("assert_subject_erased(", "skipped("),
    )?;
    fails_once(
        &root,
        "data-inventory.toml: the product has accounts, and no test calls `baukit_test::assert_subject_erased`",
    )?;
    fs::write(&path, original)?;
    passes(&root)
}

#[test]
fn a_product_with_sign_in_needs_its_api_document() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generated(WITH_SIGN_IN, parent.path())?;
    fs::remove_file(root.join("backend/openapi.json"))?;
    fails_once(&root, "backend/openapi.json: missing")
}

#[test]
fn a_secret_in_the_environment_needs_a_reason() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        "deploy/proxy.yaml",
        "envFrom:\n  - secretRef: {name: proxy}\n",
    )?;
    fails_once(root.path(), "deploy/proxy.yaml:1: `envFrom`")?;
    write(
        root.path(),
        "baukit-check.toml",
        "[security.env-secrets]\n\"deploy/proxy.yaml\" = \"The proxy reads its key with getenv.\"\n",
    )?;
    passes(root.path())
}

#[test]
fn the_generated_dockerfile_runs_a_pre_build_step_with_its_cargo_settings() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generated("backend", parent.path())?;
    write(&root, "backend/tool/Cargo.toml", "")?;
    let manifest = root.join("baukit.toml");
    let mut settings = fs::read_to_string(&manifest)?;
    settings.push_str(
        "\n[[backend.image.pre_build]]\ncommand = [\"cargo\", \"run\", \"--manifest-path\", \"tool/Cargo.toml\"]\n",
    );
    fs::write(&manifest, settings)?;
    generate_dockerfile(&root, false)?;
    passes(&root)?;
    write(&root, "backend/tool/.cargo/config.toml", "")?;
    fails_once(
        &root,
        "runs in `/workspace`, where Cargo does not read `backend/tool/.cargo/config.toml`",
    )
}

#[test]
fn a_consent_table_after_the_grants_of_the_app_role_needs_its_own_revoke() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let (_, options) = snapshot_flavors(parent.path())
        .find(|(name, _)| *name == "backend")
        .context("no flavor backend")?;
    let root = generate_new(&options)?;
    let later = "backend/migrations/9001_consent.sql";
    let consent = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../rust/crates/baukit-data-subject/migrations/0003_consent.sql"),
    )?;
    write(&root, later, &consent)?;
    fails_once(
        &root,
        "9001_consent.sql: the login `snapshot_app_app` gets UPDATE on `consent_records`",
    )?;
    write(
        &root,
        later,
        &format!("{consent}\nREVOKE UPDATE ON consent_records FROM snapshot_app_app;\n"),
    )?;
    passes(&root)
}

#[test]
fn a_hypertable_policy_needs_an_owner_that_may_log_in() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let (_, options) = snapshot_flavors(parent.path())
        .find(|(name, _)| *name == "backend")
        .context("no flavor backend")?;
    let root = generate_new(&options)?;
    let later = "backend/migrations/9001_readings.sql";
    let readings = "CREATE ROLE readings_owner NOLOGIN;
CREATE TABLE readings (time TIMESTAMPTZ NOT NULL, value INT);
SELECT create_hypertable('readings', by_range('time'));
SELECT add_retention_policy('readings', INTERVAL '30 days');
ALTER TABLE readings OWNER TO readings_owner;
";
    write(&root, later, readings)?;
    fails_once(
        &root,
        "9001_readings.sql: `readings` belongs to `readings_owner`, a `NOLOGIN` role",
    )?;
    write(
        &root,
        later,
        &format!("{readings}SELECT remove_retention_policy('readings');\n"),
    )?;
    passes(&root)
}
