use std::{fs, path::Path};

use baukit_cli::{AuthProvider, Component, Components, NewOptions, QualityProfile, generate_new};

const STATEMENT: &str = "docs/accessibility-statement.md";

fn options(parent: &Path, components: &[Component], auth: Option<AuthProvider>) -> NewOptions {
    NewOptions {
        name: "a11y-statement".to_owned(),
        directory: parent.to_path_buf(),
        components: components.iter().copied().collect::<Components>(),
        auth,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Standard,
        issued_on: None,
    }
}

fn statement(components: &[Component]) -> anyhow::Result<Option<String>> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&options(parent.path(), components, None))?;
    let path = root.join(STATEMENT);
    if !path.exists() {
        return Ok(None);
    }
    Ok(Some(fs::read_to_string(path)?))
}

#[test]
fn backend_only_products_get_no_accessibility_statement() -> anyhow::Result<()> {
    assert_eq!(statement(&[Component::Backend])?, None);
    Ok(())
}

#[test]
fn web_products_get_a_german_and_english_statement_backed_by_the_axe_gate() -> anyhow::Result<()> {
    let text = statement(&[Component::Web])?
        .ok_or_else(|| anyhow::anyhow!("web product has no {STATEMENT}"))?;
    for expected in [
        "### Erklärung zur Barrierefreiheit",
        "### Accessibility statement",
        "a11y-statement",
        "EN 301 549",
        "BFSG",
        "TODO(owner)",
        "web/e2e/tests/qa-axe.spec.ts",
    ] {
        assert!(text.contains(expected), "{STATEMENT} lacks {expected:?}");
    }
    assert!(!text.contains("eslint-plugin-react-native-a11y"));
    assert!(
        !text.contains("{{"),
        "{STATEMENT} has unrendered template syntax"
    );
    Ok(())
}

#[test]
fn mobile_products_cite_the_native_accessibility_lint() -> anyhow::Result<()> {
    let text = statement(&[Component::Mobile])?
        .ok_or_else(|| anyhow::anyhow!("mobile product has no {STATEMENT}"))?;
    assert!(text.contains("eslint-plugin-react-native-a11y"));
    assert!(!text.contains("qa-axe"));
    Ok(())
}

#[test]
fn auth_web_products_scan_the_delete_profile_page() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&options(
        parent.path(),
        &[Component::Backend, Component::Web],
        Some(AuthProvider::Oidc),
    ))?;
    let qa_config = fs::read_to_string(root.join("web/e2e/qa.config.ts"))?;
    assert!(qa_config.contains("path: '/?page=delete-profile'"));

    let plain = tempfile::tempdir()?;
    let root = generate_new(&options(plain.path(), &[Component::Web], None))?;
    let qa_config = fs::read_to_string(root.join("web/e2e/qa.config.ts"))?;
    assert!(!qa_config.contains("delete-profile"));
    Ok(())
}
