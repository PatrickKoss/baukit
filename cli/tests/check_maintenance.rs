use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use baukit_cli::generate_new;

use crate::snapshot_flavors;

use snapshot_flavors::snapshot_flavors;

const FINDINGS_EXIT: i32 = 1;
const PUSH_CLAIMS: &str = "backend/migrations/9001_push_claims.sql";
const PUSH_CLAIMS_SQL: &str = "CREATE TABLE push_delivery_claims (owner_id text, local_date date, kind text, claimed_at timestamptz);\n";

fn check(root: &Path) -> Result<(i32, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["check", "maintenance", "--root"])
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
    ensure!(output.contains("maintenance: 1 finding\n"), "{output}");
    Ok(())
}

fn generated(flavor: &str, parent: &Path) -> Result<PathBuf> {
    let (_, options) = snapshot_flavors(parent)
        .find(|(name, _)| *name == flavor)
        .with_context(|| format!("no flavor {flavor}"))?;
    generate_new(&options)
}

fn purge_list(root: &Path) -> Result<PathBuf> {
    fs::read_dir(root.join("backend/crates"))?
        .filter_map(|entry| Some(entry.ok()?.path().join("src/maintenance.rs")))
        .find(|path| path.exists())
        .context("no maintenance.rs")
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

#[test]
fn a_purge_list_that_lost_the_synced_tables_fails() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generated("backend", parent.path())?;
    let path = purge_list(&root)?;
    let original = fs::read_to_string(&path)?;
    ensure!(original.contains("tombstone_purges("));
    fs::write(&path, original.replace("tombstone_purges(", "skipped("))?;
    for part in [
        "baukit_sync::purge::tombstone_purges",
        "first make every client rebuild on a 409 `resync_required`",
        "docs/guide/data-and-sync.md",
        "keep its rows and list the table in [maintenance.unpurged-tables]",
    ] {
        fails_once(&root, part)?;
    }
    fs::write(&path, original)?;
    passes(&root)
}

#[test]
fn a_new_expiring_table_needs_a_purge_or_a_reason() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generated("backend", parent.path())?;
    fs::write(root.join(PUSH_CLAIMS), PUSH_CLAIMS_SQL)?;
    fails_once(&root, "creates `push_delivery_claims`")?;

    let config = root.join("baukit-check.toml");
    let original = fs::read_to_string(&config).unwrap_or_default();
    let keep = |reason: &str| {
        fs::write(
            &config,
            format!(
                "{original}\n[maintenance.unpurged-tables]\npush_delivery_claims = \"{reason}\"\n"
            ),
        )
    };
    keep("The monthly report counts them.")?;
    passes(&root)?;
    keep(" ")?;
    fails_once(&root, "`push_delivery_claims` has no reason")?;

    keep("The monthly report counts them.")?;
    fs::remove_file(root.join(PUSH_CLAIMS))?;
    fails_once(&root, "remove the entry")
}

#[test]
fn a_synced_table_whose_owner_is_a_user_id_needs_a_purge() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generated("backend", parent.path())?;
    fs::write(
        root.join("backend/migrations/9001_notes.sql"),
        "CREATE TABLE notes (id uuid, user_id uuid, revision bigint, deleted_at timestamptz, PRIMARY KEY (user_id, id));\n",
    )?;
    fails_once(&root, "creates `notes`")?;
    fails_once(&root, "whose selector returns `user_id AS owner_id`")?;

    let path = purge_list(&root)?;
    let original = fs::read_to_string(&path)?;
    let listed = "const NOTES: TombstoneTable = TombstoneTable::new(\"notes\", SELECT, DELETE);";
    fs::write(&path, format!("{original}\n{listed}\n"))?;
    passes(&root)
}

#[test]
fn a_table_of_the_product_with_the_name_of_a_crate_table_passes() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generated("backend", parent.path())?;
    fs::write(
        root.join("backend/migrations/9001_oauth.sql"),
        "CREATE TABLE oauth_states (id uuid, tenant_id uuid, state_hash text, expires_at timestamptz);\n",
    )?;
    passes(&root)
}

#[test]
fn an_enabled_maintenance_run_needs_its_program_in_the_api_image() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generated("backend", parent.path())?;
    let path = root.join("backend/Dockerfile");
    let dockerfile = fs::read_to_string(&path)?;
    let copy = "COPY --from=builder /out/purge /app/purge\n";
    ensure!(dockerfile.contains(copy));
    fs::write(&path, dockerfile.replacen(copy, "", 1))?;
    let (code, output) = check(&root)?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    for file in ["deploy/values.yaml", "deploy/gitops/base/helmrelease.yaml"] {
        ensure!(
            output.contains(&format!(
                "{file}: sets `maintenance.enabled`, and the `api` image of backend/Dockerfile has no `/app/purge`"
            )),
            "{output}"
        );
    }
    fs::write(
        &path,
        dockerfile.replacen(copy, "COPY out/tidy /app/tidy\n", 1),
    )?;
    for file in ["deploy/values.yaml", "deploy/gitops/base/helmrelease.yaml"] {
        let values = fs::read_to_string(root.join(file))?;
        let values = values.replace("maintenance:\n", "maintenance: &run\n");
        let indent = if file.ends_with("values.yaml") {
            "  "
        } else {
            "      "
        };
        fs::write(
            root.join(file),
            values.replace(
                "maintenance: &run\n",
                &format!("maintenance:\n{indent}command: [/app/tidy]\n"),
            ),
        )?;
    }
    passes(&root)
}
