use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use minijinja::{Environment, context};
use serde::{Deserialize, Serialize};

use crate::{Manifest, doctor_frontend::web_renders_expo_routes};

/// The `[web]` section of `baukit.toml`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct WebManifest {
    #[serde(skip_serializing_if = "WebImage::is_empty")]
    pub image: WebImage,
}

impl WebManifest {
    pub fn is_empty(&self) -> bool {
        self.image.is_empty()
    }
}

/// `[web.image]`: what the web image build reads besides `web/`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct WebImage {
    /// Files or directories outside `web/` the web build reads, relative to the product root.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extra_inputs: Vec<String>,
}

impl WebImage {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

const WEB_DOCKERFILE: &str = "web/Dockerfile";
const WEB_DOCKERIGNORE: &str = "web/Dockerfile.dockerignore";
pub(crate) const WEB_DOCKERFILE_TEMPLATE: &str = "web/Dockerfile.jinja";
pub(crate) const WEB_DOCKERIGNORE_TEMPLATE: &str = "web/image.dockerignore.jinja";
pub(crate) const FIXED_IMAGE_INPUTS: [&str; 2] = [
    "limits.json",
    "tests/fixtures/resource-budget-measurements-v1.json",
];

fn extra_input(value: &str) -> Result<String> {
    let trimmed = value.trim_end_matches('/');
    super::path(trimmed, false)
        .with_context(|| format!("web.image.extra_inputs entry `{value}`"))?;
    ensure!(
        trimmed
            .split('/')
            .all(|part| !part.is_empty() && part != "."),
        "web.image.extra_inputs entry `{value}` must not contain empty or `.` segments"
    );
    Ok(trimmed.to_owned())
}

fn extra_inputs(manifest: &Manifest) -> Result<Vec<String>> {
    let mut inputs = Vec::new();
    for value in &manifest.web.image.extra_inputs {
        let input = extra_input(value)?;
        ensure!(
            !inputs.contains(&input),
            "web.image.extra_inputs lists `{input}` twice"
        );
        inputs.push(input);
    }
    Ok(inputs)
}

/// The extra inputs and, with sign-in, the generated API types, which the tests of the account pages
/// import and `tsc` therefore reads in the web build.
pub(crate) fn image_inputs(manifest: &Manifest) -> Result<Vec<String>> {
    let mut inputs = extra_inputs(manifest)?;
    if !manifest.capabilities.components.backend() || manifest.capabilities.auth.is_none() {
        return Ok(inputs);
    }
    for consumer in manifest.openapi.consumers() {
        let covered = Path::new(consumer).starts_with("web")
            || inputs
                .iter()
                .any(|input| Path::new(consumer).starts_with(input));
        if !covered {
            inputs.push(extra_input(consumer)?);
        }
    }
    Ok(inputs)
}

pub(crate) fn validate(manifest: &Manifest) -> Result<()> {
    if manifest.web.is_empty() {
        return Ok(());
    }
    ensure!(
        manifest.capabilities.components.web(),
        "web.image requires capabilities.web = true"
    );
    extra_inputs(manifest).map(|_| ())
}

/// The web image files for `manifest`, as `(path relative to the product root, content)` pairs.
///
/// # Errors
///
/// Fails when `web.image` does not validate or a template does not render.
pub fn render_web_image(manifest: &Manifest) -> Result<Vec<(PathBuf, String)>> {
    validate(manifest)?;
    let inputs = image_inputs(manifest)?;
    let mut environment = Environment::new();
    environment.set_keep_trailing_newline(true);
    let context = context! { context => context! {
        extra_inputs => inputs,
        version_label => super::VERSION_LABEL,
        template_version => &manifest.template_version,
    } };
    let dockerfile = environment
        .render_str(
            include_str!("../../../templates/web/web/Dockerfile.jinja"),
            &context,
        )
        .context("could not render web Dockerfile")?;
    let dockerignore = environment
        .render_str(
            include_str!("../../../templates/web/web/image.dockerignore.jinja"),
            &context,
        )
        .context("could not render web Dockerfile.dockerignore")?;
    Ok(vec![
        (PathBuf::from(WEB_DOCKERFILE), dockerfile),
        (PathBuf::from(WEB_DOCKERIGNORE), dockerignore),
    ])
}

/// True when `root` has a Vite web app that the generated web image builds. A `web/` that renders
/// the Expo routes builds through the mobile toolchain and keeps its own image.
pub(crate) fn builds_web_image(root: &Path, manifest: &Manifest) -> Result<bool> {
    Ok(manifest.capabilities.components.web() && !web_renders_expo_routes(root)?)
}

/// Adds a doctor failure for each web image file that is missing or differs from the render.
///
/// # Errors
///
/// Fails when `web.image` does not render or a present file cannot be read.
pub(crate) fn validate_rendered_web_image(
    root: &Path,
    manifest: &Manifest,
    failures: &mut Vec<String>,
) -> Result<()> {
    if !builds_web_image(root, manifest)? {
        return Ok(());
    }
    for (relative, rendered) in render_web_image(manifest)? {
        let path = root.join(&relative);
        if !path.is_file() {
            failures.push(format!(
                "missing web image file `{}`; run `baukit generate dockerfile`",
                relative.display()
            ));
            continue;
        }
        let existing =
            std::fs::read(&path).with_context(|| format!("could not read {}", path.display()))?;
        if existing != rendered.as_bytes() {
            failures.push(format!(
                "web image file `{}` differs from the render; run `baukit generate dockerfile`",
                relative.display()
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
