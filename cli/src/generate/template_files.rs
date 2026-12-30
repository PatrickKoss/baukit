use std::{collections::BTreeMap, path::Path};

use anyhow::Result;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

use crate::{
    TEMPLATE_VERSION,
    check::{TEMPLATE_FILES_MANIFEST, render_manifest, sha256_hex},
    manifest::read_manifest,
};

use super::{NewOptions, render::RenderedFiles, render_for_destination_at};

/// Rendered files the product extends through hooks instead of editing. The criterion: baukit
/// tooling whose logic is the same in every product, so a fork stops template fixes from
/// reaching it. Product code, product configuration and docs about the product stay out.
const TEMPLATE_OWNED: &[&str] = &[
    // Gate, OpenAPI, lockfile, Keycloak reconcile and lint scripts with their tests and fixtures.
    "scripts/**",
    // Web and mobile build, token and QA harness scripts.
    "web/scripts/**",
    "mobile/scripts/**",
    // The `make ui-explore` checks; product properties go in `web/e2e/explore/spec.ts`.
    "web/e2e/explore/{dialogs,dialogs.test,properties,stubs,stubs.test,texts,vite.config,vite.config.test}.ts",
    // The web image's nginx config and entrypoint; products add `web/nginx/product.d/` files.
    "web/nginx/*.conf",
    "web/nginx/*.sh",
    // CI; product jobs go through the quality-gate.local.sh hook.
    ".github/workflows/**",
    // The Corepack lockfile that the workflows install from.
    ".github/corepack/**",
    // The runner labels actionlint accepts in the owned workflows.
    ".github/actionlint.yaml",
    // Docs that describe the owned tooling.
    "docs/quality-gate.md",
    "docs/gate-remote-hosts.md",
    "docs/gate-shared-host.md",
    "docs/observability-lint.md",
    "docs/openapi-drift.md",
    // Baukit's make targets; the product Makefile includes them.
    "make/baukit.mk",
    // Baukit's agent skills.
    ".agents/skills/**",
    ".claude/skills/**",
];

fn owned_set() -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in TEMPLATE_OWNED {
        builder.add(GlobBuilder::new(pattern).literal_separator(true).build()?);
    }
    Ok(builder.build()?)
}

/// Renders the template-owned files `baukit new` would write for the product at `root`, keyed by
/// product-relative path.
pub(crate) fn render_template_owned(root: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    render_matching(root, &owned_set()?)
}

/// Renders the template-owned files like [`render_template_owned`], with `template_version` in
/// place of the CLI's own.
pub(crate) fn render_template_owned_at(
    root: &Path,
    template_version: &str,
) -> Result<BTreeMap<String, Vec<u8>>> {
    render_matching_at(root, &owned_set()?, template_version)
}

/// Renders what `baukit new` would write for the product at `root` from its `baukit.toml`, keeping
/// only the paths `filter` matches.
pub(crate) fn render_matching(root: &Path, filter: &GlobSet) -> Result<BTreeMap<String, Vec<u8>>> {
    render_matching_at(root, filter, TEMPLATE_VERSION)
}

fn render_matching_at(
    root: &Path,
    filter: &GlobSet,
    template_version: &str,
) -> Result<BTreeMap<String, Vec<u8>>> {
    let manifest = read_manifest(root)?;
    let options = NewOptions {
        name: manifest.app.name,
        directory: root.to_owned(),
        components: manifest.capabilities.components,
        auth: manifest.capabilities.auth,
        force: false,
        into_existing: true,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: manifest.port_offset,
        quality: manifest.quality.profile,
        issued_on: None,
    };
    Ok(render_for_destination_at(&options, root, template_version)?
        .into_iter()
        .map(|(path, contents)| (path.to_string_lossy().replace('\\', "/"), contents))
        .filter(|(path, _)| filter.is_match(path))
        .collect())
}

/// Adds `.baukit/template-files.toml` with the hash of every template-owned rendered file.
pub(crate) fn add_template_files_manifest(rendered: &mut RenderedFiles) -> Result<()> {
    let owned = owned_set()?;
    let files: BTreeMap<String, String> = rendered
        .iter()
        .filter(|(path, _)| owned.is_match(path))
        .map(|(path, contents)| {
            (
                path.to_string_lossy().replace('\\', "/"),
                sha256_hex(contents),
            )
        })
        .collect();
    rendered.insert(
        TEMPLATE_FILES_MANIFEST.into(),
        render_manifest(files)?.into_bytes(),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn manifest_lists_only_template_owned_files() -> Result<()> {
        let mut rendered = RenderedFiles::new();
        for path in [
            "scripts/quality-gate.sh",
            ".github/workflows/ci.yml",
            "backend/Cargo.toml",
            "docs/adr/0001.md",
            "web/nginx/default.conf",
            "web/nginx/30-baukit-runtime.sh",
            "web/nginx/product.d/routes.conf",
            "web/nginx/product.d/maps.values",
            "web/e2e/explore/dialogs.ts",
            "web/e2e/explore/properties.ts",
            "web/e2e/explore/vite.config.ts",
            "web/e2e/explore/spec.ts",
        ] {
            rendered.insert(PathBuf::from(path), b"x\n".to_vec());
        }
        add_template_files_manifest(&mut rendered)?;
        let manifest = rendered
            .get(&PathBuf::from(TEMPLATE_FILES_MANIFEST))
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
            .unwrap_or_default();
        assert!(
            manifest.contains("\"scripts/quality-gate.sh\" = "),
            "{manifest}"
        );
        assert!(
            manifest.contains("\".github/workflows/ci.yml\" = "),
            "{manifest}"
        );
        assert!(!manifest.contains("backend/Cargo.toml"), "{manifest}");
        assert!(!manifest.contains("docs/adr"), "{manifest}");
        assert!(
            manifest.contains("\"web/nginx/default.conf\" = "),
            "{manifest}"
        );
        assert!(
            manifest.contains("\"web/nginx/30-baukit-runtime.sh\" = "),
            "{manifest}"
        );
        assert!(!manifest.contains("product.d"), "{manifest}");
        for owned in ["dialogs", "properties", "vite.config"] {
            let entry = format!("\"web/e2e/explore/{owned}.ts\" = ");
            assert!(manifest.contains(&entry), "{manifest}");
        }
        assert!(!manifest.contains("explore/spec.ts"), "{manifest}");
        Ok(())
    }
}
