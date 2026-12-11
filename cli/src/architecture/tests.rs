use std::{collections::BTreeMap, path::PathBuf};

use super::{RenderedTree, mermaid, render};

#[test]
fn ids_keep_only_the_safe_alphabet() {
    assert_eq!(mermaid::id("r_", "Suite hub"), "r_suite_hub");
    assert_eq!(mermaid::id("r_", "Ünï \"co\" | <x>"), "r_n_co_x");
    assert_eq!(mermaid::id("p_", "my-app--2"), "p_my_app_2");
}

#[test]
fn labels_escape_mermaid_syntax() {
    assert_eq!(
        mermaid::label(&["a \"b\" <c> #1 | d", "e"]),
        "\"a #quot;b#quot; #lt;c#gt; #35;1 #124; d<br/>e\""
    );
}

fn tree(files: &[(&str, &str)]) -> BTreeMap<PathBuf, Vec<u8>> {
    files
        .iter()
        .map(|(path, text)| (PathBuf::from(path), text.as_bytes().to_vec()))
        .collect()
}

const WEB_ONLY: &str = "schema_version = 1\ntemplate_version = \"0.1.0\"\n[app]\nname = \"w\"\n\
[capabilities]\nbackend = false\nmobile = false\nweb = true\n\
[dependencies.baukit]\nsource = \"registry\"\nversion = \"0.1.0\"\n\
[openapi]\nschema = \"backend/openapi.json\"\n";

#[test]
fn a_product_without_a_backend_needs_no_deploy_or_openapi_inputs() -> anyhow::Result<()> {
    let files = tree(&[("baukit.toml", WEB_ONLY)]);
    let document = render(&RenderedTree::new(&files))?;
    assert!(!document.contains("deploy/values.yaml is missing"));
    assert!(!document.contains("## Interfaces"));
    assert!(document.contains("No backend, so no data leaves the clients"));
    Ok(())
}

#[test]
fn a_missing_manifest_is_an_error_not_a_panic() {
    let files = tree(&[]);
    let error = render(&RenderedTree::new(&files)).err();
    assert!(error.is_some_and(|error| error.to_string().contains("baukit.toml is missing")));
}

#[test]
fn an_unknown_operator_field_is_an_error() {
    let manifest = format!(
        "{WEB_ONLY}[architecture.operator]\nname = \"a\"\nlocation = \"EU\"\nphone = \"1\"\n"
    );
    let files = tree(&[("baukit.toml", &manifest)]);
    assert!(render(&RenderedTree::new(&files)).is_err());
}
