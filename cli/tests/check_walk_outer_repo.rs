use std::{fs, path::Path, process::Command};

use anyhow::{Context, Result, ensure};
use baukit_cli::security_txt::CivilDate;

const PRODUCT: &str = "gen/product";
const WEB_FILE: &str = "web/public/.well-known/security.txt";
const STALE_FILE: &str = "stale/security.txt";
const CURRENT_DAYS_AHEAD: i64 = 200;

fn write(root: &Path, path: &str, content: &str) -> Result<()> {
    let file = root.join(path);
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(file, content)?;
    Ok(())
}

fn git_init(root: &Path) -> Result<()> {
    let status = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["init", "-q"])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .status()?;
    ensure!(status.success(), "git init failed");
    Ok(())
}

fn check(root: &Path) -> Result<(i32, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["check", "security-txt", "--root"])
        .arg(root)
        .output()?;
    let code = output.status.code().context("baukit was killed")?;
    Ok((code, String::from_utf8(output.stdout)?))
}

fn write_product(outer: &Path) -> Result<()> {
    let product = outer.join(PRODUCT);
    write(&product, "baukit.toml", "[capabilities]\nweb = true\n")?;
    let expires = CivilDate::today()?.add_days(CURRENT_DAYS_AHEAD);
    write(
        &product,
        WEB_FILE,
        &format!("Contact: mailto:security@example.com\nExpires: {expires}T12:00:00Z\n"),
    )?;
    write(&product, ".gitignore", "stale/\n")?;
    write(&product, STALE_FILE, "not a security.txt\n")
}

fn assert_only_the_product_ignores_count(outer: &Path) -> Result<()> {
    let (code, output) = check(&outer.join(PRODUCT))?;
    ensure!(code == 0, "{output}");
    ensure!(output == "security-txt: ok\n", "{output}");
    Ok(())
}

#[test]
fn a_product_under_a_gitignored_directory_of_an_outer_repository_sees_its_files() -> Result<()> {
    let outer = tempfile::tempdir()?;
    git_init(outer.path())?;
    write(outer.path(), ".gitignore", "gen/\n")?;
    write_product(outer.path())?;
    assert_only_the_product_ignores_count(outer.path())
}

#[test]
fn a_parent_gitignore_outside_any_repository_does_not_hide_product_files() -> Result<()> {
    let outer = tempfile::tempdir()?;
    write(outer.path(), ".gitignore", "gen/\nweb/\n")?;
    write_product(outer.path())?;
    assert_only_the_product_ignores_count(outer.path())
}

#[test]
fn a_product_inside_an_outer_repository_still_honours_its_own_gitignore() -> Result<()> {
    let outer = tempfile::tempdir()?;
    git_init(outer.path())?;
    write(outer.path(), ".gitignore", "gen/\n")?;
    write_product(outer.path())?;
    fs::remove_file(outer.path().join(PRODUCT).join(".gitignore"))?;
    let (code, output) = check(&outer.path().join(PRODUCT))?;
    ensure!(code != 0, "{output}");
    ensure!(output.contains(STALE_FILE), "{output}");
    Ok(())
}
