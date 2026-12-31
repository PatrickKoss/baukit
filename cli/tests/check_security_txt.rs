use std::{fs, path::Path, process::Command};

use anyhow::{Context, Result, ensure};
use baukit_cli::{
    Component, Components, NewOptions, QualityProfile, generate_new,
    security_txt::{CivilDate, MAX_AHEAD_DAYS, RENEW_WITHIN_DAYS},
};

const FINDINGS_EXIT: i32 = 1;
const WEB_FILE: &str = "web/public/.well-known/security.txt";
const CONTACT: &str = "Contact: mailto:security@example.com\n";

fn check(root: &Path, extra: &[&str]) -> Result<(i32, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["check", "security-txt"])
        .args(extra)
        .arg("--root")
        .arg(root)
        .output()?;
    let code = output.status.code().context("baukit was killed")?;
    Ok((code, String::from_utf8(output.stdout)?))
}

fn write(root: &Path, path: &str, content: &str) -> Result<()> {
    let file = root.join(path);
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(file, content)?;
    Ok(())
}

fn expires_in(days: i64) -> Result<String> {
    Ok(format!(
        "Expires: {}T12:00:00Z\n",
        CivilDate::today()?.add_days(days)
    ))
}

fn product(capability: &str) -> String {
    format!("[capabilities]\n{capability} = true\n")
}

fn assert_fails(root: &Path, expected: &str) -> Result<()> {
    let (code, output) = check(root, &[])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    ensure!(output.contains(expected), "{output}");
    Ok(())
}

#[test]
fn a_current_file_passes() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(root.path(), "baukit.toml", &product("web"))?;
    write(
        root.path(),
        WEB_FILE,
        &format!("{CONTACT}{}", expires_in(200)?),
    )?;
    let (code, output) = check(root.path(), &[])?;
    ensure!(code == 0, "{output}");
    assert_eq!(output, "security-txt: ok\n");
    Ok(())
}

#[test]
fn a_missing_expires_fails() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(root.path(), WEB_FILE, CONTACT)?;
    assert_fails(root.path(), "missing the required `Expires` field")
}

#[test]
fn a_missing_contact_fails() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(root.path(), WEB_FILE, &expires_in(200)?)?;
    assert_fails(root.path(), "missing the required `Contact` field")
}

#[test]
fn a_past_expires_fails() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        WEB_FILE,
        &format!("{CONTACT}{}", expires_in(-1)?),
    )?;
    assert_fails(root.path(), "passed on")
}

#[test]
fn an_expires_within_thirty_days_fails() -> Result<()> {
    let root = tempfile::tempdir()?;
    let soon = expires_in(RENEW_WITHIN_DAYS)?;
    write(root.path(), WEB_FILE, &format!("{CONTACT}{soon}"))?;
    assert_fails(root.path(), "within 30 days")
}

#[test]
fn an_expires_more_than_a_year_ahead_fails() -> Result<()> {
    let root = tempfile::tempdir()?;
    let late = expires_in(MAX_AHEAD_DAYS + 1)?;
    write(root.path(), WEB_FILE, &format!("{CONTACT}{late}"))?;
    assert_fails(root.path(), "more than a year ahead")
}

#[test]
fn a_public_product_without_security_txt_fails() -> Result<()> {
    for capability in ["backend", "web", "pwa"] {
        let root = tempfile::tempdir()?;
        write(root.path(), "baukit.toml", &product(capability))?;
        assert_fails(root.path(), "has no security.txt")?;
    }
    Ok(())
}

#[test]
fn a_repository_without_a_public_origin_needs_no_security_txt() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        "baukit.toml",
        "[capabilities]\nbackend = false\nmobile = true\n",
    )?;
    let (code, output) = check(root.path(), &[])?;
    ensure!(code == 0, "{output}");
    let library = tempfile::tempdir()?;
    write(library.path(), "src/lib.rs", "")?;
    let (code, output) = check(library.path(), &[])?;
    ensure!(code == 0, "{output}");
    Ok(())
}

#[test]
fn update_renews_an_expired_file_until_the_check_passes() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        WEB_FILE,
        &format!("{CONTACT}Expires: 2020-01-01T00:00:00Z\n"),
    )?;
    assert_fails(root.path(), "passed on")?;
    let (code, output) = check(root.path(), &["--update"])?;
    ensure!(code == 0, "{output}");
    ensure!(output.contains("renewed `Expires`"), "{output}");
    let (code, output) = check(root.path(), &[])?;
    ensure!(code == 0, "{output}");
    Ok(())
}

fn options(directory: &Path, components: &[Component], issued_on: Option<CivilDate>) -> NewOptions {
    NewOptions {
        name: "disclosed".to_owned(),
        directory: directory.to_path_buf(),
        components: Components::from_iter(components.iter().copied()),
        auth: None,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Standard,
        issued_on,
    }
}

fn generated(
    components: &[Component],
    issued_on: Option<CivilDate>,
) -> Result<(tempfile::TempDir, std::path::PathBuf)> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&options(parent.path(), components, issued_on))?;
    Ok((parent, root))
}

#[test]
fn generating_again_on_a_later_day_keeps_the_expiry_and_reports_other_changes() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let mut options = options(
        parent.path(),
        &[Component::Backend, Component::Web],
        CivilDate::new(2026, 3, 1).ok(),
    );
    let root = generate_new(&options)?;
    let path = root.join(WEB_FILE);
    let first = fs::read_to_string(&path)?;
    options.force = true;
    options.issued_on = CivilDate::new(2026, 3, 2).ok();
    generate_new(&options)?;
    ensure!(fs::read_to_string(&path)? == first);

    fs::write(
        &path,
        first.clone() + "Policy: https://example.com/policy\n",
    )?;
    ensure!(generate_new(&options).is_err());
    ensure!(fs::read_to_string(root.join("baukit-conflicts.txt"))?.contains(WEB_FILE));
    Ok(())
}

#[test]
fn every_public_origin_gets_a_file_with_the_injected_expiry() -> Result<()> {
    let issued = CivilDate::new(2026, 3, 1)?;
    let (_parent, root) = generated(&[Component::Backend, Component::Web], Some(issued))?;
    for path in [WEB_FILE, "backend/crates/disclosed-bin/src/security.txt"] {
        let text = fs::read_to_string(root.join(path)).with_context(|| path.to_owned())?;
        ensure!(
            text.contains("Expires: 2027-02-28T00:00:00Z\n"),
            "{path}: {text}"
        );
        ensure!(text.contains("Contact: mailto:security@"), "{path}: {text}");
        ensure!(
            !text.lines().any(|line| line.starts_with("Policy:")),
            "{path}: {text}"
        );
    }
    let api = fs::read_to_string(root.join("backend/crates/disclosed-bin/src/security.txt"))?;
    for host in [
        "disclosed-testing.lab.example.com",
        "disclosed.lab.example.com",
    ] {
        let line = format!("Canonical: https://{host}/.well-known/security.txt\n");
        ensure!(api.contains(&line), "{api}");
    }
    let web = fs::read_to_string(root.join(WEB_FILE))?;
    ensure!(!web.contains("\nCanonical:"), "{web}");
    ensure!(root.join("SECURITY.md").is_file());
    ensure!(root.join("docs/incident-response.md").is_file());
    let (pwa_parent, pwa) = generated(&[Component::Mobile, Component::Pwa], Some(issued))?;
    ensure!(pwa.join("mobile/public/.well-known/security.txt").is_file());
    drop(pwa_parent);
    let (native_parent, native) = generated(&[Component::Mobile], Some(issued))?;
    ensure!(
        !native
            .join("mobile/public/.well-known/security.txt")
            .exists()
    );
    drop(native_parent);
    Ok(())
}

#[test]
fn a_freshly_generated_product_passes_the_check() -> Result<()> {
    let (_parent, root) = generated(&[Component::Backend, Component::Web], None)?;
    let (code, output) = check(&root, &[])?;
    ensure!(code == 0, "{output}");
    Ok(())
}

/// The hostnames an overlay patches into the API's HTTPRoute.
fn api_route_hosts(overlay: &Path) -> Result<Vec<String>> {
    let source = fs::read_to_string(overlay.join("kustomization.yaml"))?;
    let kustomization: serde_json::Value = serde_yaml_ng::from_str(&source)?;
    let patches = kustomization["patches"].as_array().context("patches")?;
    patches
        .iter()
        .filter(|patch| {
            patch["target"]["kind"] == "HTTPRoute" && patch["target"]["name"] == "disclosed"
        })
        .map(|patch| {
            let operations: serde_json::Value =
                serde_yaml_ng::from_str(patch["patch"].as_str().context("inline patch")?)?;
            ensure!(operations[0]["path"] == "/spec/hostnames/0", "{operations}");
            Ok(operations[0]["value"].as_str().context("host")?.to_owned())
        })
        .collect()
}

#[test]
fn a_product_with_only_http_routes_passes_doctor_and_names_their_hosts() -> Result<()> {
    let (_parent, root) = generated(&[Component::Backend, Component::Web], None)?;
    let gitops = root.join("deploy/gitops");
    let edge = fs::read_to_string(gitops.join("base/edge.yaml"))?;
    let kinds: Vec<&str> = edge
        .lines()
        .filter_map(|line| line.strip_prefix("kind: "))
        .collect();
    assert_eq!(kinds, ["HTTPRoute", "HTTPRoute"]);

    let api = fs::read_to_string(root.join("backend/crates/disclosed-bin/src/security.txt"))?;
    let canonicals: Vec<&str> = api
        .lines()
        .filter_map(|line| line.strip_prefix("Canonical: "))
        .collect();
    let mut served = Vec::new();
    for environment in ["testing", "production"] {
        for host in api_route_hosts(&gitops.join(environment))? {
            served.push(format!("https://{host}/.well-known/security.txt"));
        }
    }
    assert_eq!(canonicals, served);

    let (code, output) = check(&root, &[])?;
    ensure!(code == 0, "{output}");
    let doctor = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .current_dir(&root)
        .arg("doctor")
        .output()?;
    ensure!(
        doctor.status.success(),
        "{}",
        String::from_utf8_lossy(&doctor.stderr)
    );
    Ok(())
}

#[test]
fn the_api_file_must_name_every_api_origin() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        "baukit.toml",
        "[app]\nname = \"shop\"\n[capabilities]\nbackend = true\n[gitops]\ndomain = \"example.org\"\n",
    )?;
    let path = "backend/crates/shop-bin/src/security.txt";
    let production = "Canonical: https://shop.example.org/.well-known/security.txt\n";
    write(
        root.path(),
        path,
        &format!("{CONTACT}{}{production}", expires_in(200)?),
    )?;
    assert_fails(
        root.path(),
        "add `Canonical: https://shop-testing.example.org/.well-known/security.txt`",
    )?;
    let testing = "Canonical: https://shop-testing.example.org/.well-known/security.txt\n";
    write(
        root.path(),
        path,
        &format!("{CONTACT}{}{production}{testing}", expires_in(200)?),
    )?;
    let (code, output) = check(root.path(), &[])?;
    ensure!(code == 0, "{output}");
    Ok(())
}
