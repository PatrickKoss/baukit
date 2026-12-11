use std::fs;

use anyhow::{Result, bail, ensure};
use baukit_cli::{Component, Components, NewOptions, QualityProfile, generate_new, read_manifest};

const WAIVER: &str = r#"breaking_waivers = [{ id = "response-property-removed", operation = "GET /v1/items", reason = "no client reads name", date = "2026-12-11" }]"#;

fn product_with(waivers: &str) -> Result<(tempfile::TempDir, std::path::PathBuf)> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&NewOptions {
        name: "waived".to_owned(),
        directory: parent.path().to_path_buf(),
        components: Components::from_iter([Component::Backend]),
        auth: None,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Standard,
        issued_on: None,
    })?;
    let path = root.join("baukit.toml");
    let manifest = fs::read_to_string(&path)?;
    ensure!(manifest.contains("[openapi]\n"), "{manifest}");
    fs::write(
        &path,
        manifest.replace("[openapi]\n", &format!("[openapi]\n{waivers}\n")),
    )?;
    Ok((parent, root))
}

fn refusal(waivers: &str) -> Result<String> {
    let (_parent, root) = product_with(waivers)?;
    match read_manifest(&root) {
        Ok(manifest) => bail!("accepted {:?}", manifest.openapi.breaking_waivers),
        Err(error) => Ok(format!("{error:#}")),
    }
}

#[test]
fn a_waiver_with_reason_and_date_is_read() -> Result<()> {
    let (_parent, root) = product_with(WAIVER)?;
    let waivers = read_manifest(&root)?.openapi.breaking_waivers;
    ensure!(waivers.len() == 1, "{waivers:?}");
    ensure!(
        waivers
            .iter()
            .all(|waiver| waiver.operation == "GET /v1/items")
    );
    Ok(())
}

#[test]
fn a_waiver_without_a_reason_is_refused() -> Result<()> {
    let error = refusal(&WAIVER.replace("no client reads name", " "))?;
    ensure!(error.contains("needs a reason"), "{error}");
    Ok(())
}

#[test]
fn a_waiver_without_a_day_is_refused() -> Result<()> {
    let error = refusal(&WAIVER.replace("2026-12-11", "next week"))?;
    ensure!(error.contains("YYYY-MM-DD"), "{error}");
    Ok(())
}
