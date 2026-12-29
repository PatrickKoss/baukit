use std::{fs, path::Path, process::Command};

use anyhow::{Context, Result, ensure};
use baukit_cli::{Component, NewOptions, QualityProfile, generate_new};
use tempfile::TempDir;
use toml::Value;

struct Product {
    root: std::path::PathBuf,
    _parent: TempDir,
}

fn product(components: &[Component]) -> Result<Product> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&NewOptions {
        name: "node-pins".to_owned(),
        directory: parent.path().to_path_buf(),
        components: components.iter().copied().collect(),
        auth: None,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Strict,
        issued_on: None,
    })?;
    Ok(Product {
        root,
        _parent: parent,
    })
}

fn replace(root: &Path, path: &str, from: &str, to: &str) -> Result<()> {
    let text = fs::read_to_string(root.join(path))?;
    ensure!(text.contains(from), "{path} has no {from:?}");
    fs::write(root.join(path), text.replacen(from, to, 1))?;
    Ok(())
}

fn pin_check(root: &Path) -> Result<(bool, String)> {
    let output = Command::new("python3")
        .arg("scripts/rust-toolchain-pin.test.py")
        .current_dir(root)
        .output()?;
    Ok((
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    ))
}

fn mise_tools(root: &Path) -> Result<toml::Table> {
    let config: Value = toml::from_str(&fs::read_to_string(root.join("mise.toml"))?)?;
    Ok(config["tools"].as_table().context("[tools]")?.clone())
}

#[test]
fn only_products_with_typescript_pin_node_and_corepack() -> Result<()> {
    for (component, pinned) in [
        (Component::Backend, false),
        (Component::Web, true),
        (Component::Mobile, true),
    ] {
        let product = product(&[component])?;
        let tools = mise_tools(&product.root)?;
        for tool in ["node", "npm:corepack"] {
            assert_eq!(tools.contains_key(tool), pinned, "{component:?} {tool}");
        }
        let (passed, output) = pin_check(&product.root)?;
        assert!(passed, "{component:?}: {output}");
    }
    Ok(())
}

#[test]
fn a_place_with_another_node_or_corepack_fails_the_pin_check() -> Result<()> {
    let product = product(&[Component::Backend, Component::Web, Component::Mobile])?;
    let node = mise_tools(&product.root)?["node"]
        .as_str()
        .context("node is a version")?
        .to_owned();
    let workflow = format!("node-version: {node}");
    let image = format!("node:{node}-alpine");
    let mise = format!("node = \"{node}\"\n");
    let cases: [(&str, &str, &str, &str); 8] = [
        (
            ".github/workflows/ci.yml",
            &workflow,
            "node-version: 24.19.0",
            "ci.yml:",
        ),
        (
            ".github/workflows/native.yml",
            &workflow,
            "node-version: 26",
            "native.yml:",
        ),
        (
            ".github/workflows/ui-explore.yml",
            &workflow,
            "node-version: 24.19.0",
            "ui-explore.yml:",
        ),
        (
            "web/Dockerfile",
            &image,
            "node:24.19.0-alpine",
            "web/Dockerfile:",
        ),
        (
            "web/Dockerfile",
            "corepack@",
            "corepack@0.34.0 pnpm@",
            "corepack versions differ",
        ),
        (
            "web/package.json",
            ">=24.0.0",
            "^24.0.0",
            "web/package.json",
        ),
        (
            "mobile/package.json",
            ">=24.0.0",
            ">=24 <26",
            "mobile/package.json",
        ),
        ("mise.toml", &mise, "", "mise.toml needs"),
    ];
    for (path, from, to, message) in cases {
        let original = fs::read_to_string(product.root.join(path))?;
        replace(&product.root, path, from, to)?;
        let (passed, output) = pin_check(&product.root)?;
        assert!(!passed && output.contains(message), "{path} {to}: {output}");
        fs::write(product.root.join(path), original)?;
    }
    let (passed, output) = pin_check(&product.root)?;
    assert!(passed, "{output}");
    Ok(())
}

#[test]
fn corepack_after_node_in_mise_toml_fails_the_pin_check() -> Result<()> {
    let product = product(&[Component::Web])?;
    let path = product.root.join("mise.toml");
    let text = fs::read_to_string(&path)?;
    let corepack = text
        .lines()
        .find(|line| line.starts_with("\"npm:corepack\""))
        .context("mise.toml pins corepack")?;
    let moved = text.replacen(&format!("{corepack}\n"), "", 1);
    fs::write(&path, format!("{}\n{corepack}\n", moved.trim_end()))?;
    let (passed, output) = pin_check(&product.root)?;
    assert!(
        !passed && output.contains("needs \"npm:corepack\", then node"),
        "{output}"
    );
    Ok(())
}

fn write(root: &Path, path: &str, text: &str) -> Result<()> {
    let path = root.join(path);
    fs::create_dir_all(path.parent().context("a folder")?)?;
    fs::write(path, text)?;
    Ok(())
}

#[test]
fn a_named_fixture_folder_may_pin_other_versions() -> Result<()> {
    let product = product(&[Component::Backend, Component::Web])?;
    let root = &product.root;
    write(
        root,
        "backend/tests/fixtures/old-app/Dockerfile",
        "FROM node:18.0.0\nRUN npm install -g corepack@0.1.0\n",
    )?;
    write(root, "backend/tests/fixtures/old-app/.nvmrc", "18.0.0\n")?;
    write(
        root,
        "backend/tests/fixtures/old-app/package.json",
        r#"{"engines":{"node":"^18.0.0"}}"#,
    )?;
    let (passed, output) = pin_check(root)?;
    assert!(!passed && output.contains("old-app"), "{output}");

    replace(
        root,
        "baukit.toml",
        "[quality]\n",
        "[quality]\npin_fixtures = [\"backend/tests/fixtures/old-app\"]\n",
    )?;
    let (passed, output) = pin_check(root)?;
    assert!(passed, "{output}");

    let broken = "backend/tests/fixtures/old-app/web/package.json";
    write(root, broken, "{ broken on purpose")?;
    let (passed, output) = pin_check(root)?;
    assert!(passed, "{output}");
    for file in ["Dockerfile", ".nvmrc", "package.json"] {
        fs::remove_file(root.join("backend/tests/fixtures/old-app").join(file))?;
    }
    let (passed, output) = pin_check(root)?;
    assert!(passed, "{output}");

    write(root, "backend/tests/fixtures/old-app-2/.nvmrc", "18.0.0\n")?;
    let (passed, output) = pin_check(root)?;
    assert!(!passed && output.contains("old-app-2/.nvmrc"), "{output}");
    Ok(())
}

#[test]
fn a_fixture_folder_that_hides_nothing_or_a_real_part_fails_the_pin_check() -> Result<()> {
    let product = product(&[Component::Backend, Component::Web])?;
    let root = &product.root;
    write(root, "tests/fixtures/plain/Dockerfile", "FROM scratch\n")?;
    let settings = fs::read_to_string(root.join("baukit.toml"))?;
    for (entries, message) in [
        (r#"["tests/fixtures/gone"]"#, "is no folder"),
        (r#"["tests/fixtures/plain/Dockerfile"]"#, "is no folder"),
        (r#"["tests/fixtures/plain"]"#, "names no version"),
        (r#"["."]"#, "must be a path"),
        (r#"[""]"#, "must be a path"),
        (r#"["web/"]"#, "must be a path"),
        (r#"["tests/../web"]"#, "must be a path"),
        (r#"["web"]"#, "is a part of the product"),
        (r#""web""#, "must be a list"),
    ] {
        let named = settings.replacen(
            "[quality]\n",
            &format!("[quality]\npin_fixtures = {entries}\n"),
            1,
        );
        ensure!(named != settings, "baukit.toml has no [quality]");
        fs::write(root.join("baukit.toml"), named)?;
        let (passed, output) = pin_check(root)?;
        assert!(!passed && output.contains(message), "{entries}: {output}");
    }
    Ok(())
}
