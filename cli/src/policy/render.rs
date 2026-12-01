use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value;

use super::tools::{Tools, stdout_of};

const CHART_NAME: &str = "baukit-app";
const SKIPPED_OVERLAYS: [&str; 1] = ["base"];
const DEFAULT_RELEASE: &str = "product";
const DEFAULT_NAMESPACE: &str = "product";

/// One `baukit-app` render: the product's `deploy/values.yaml` or one gitops overlay.
#[derive(Debug)]
pub struct Profile {
    pub name: String,
    pub namespace: String,
    pub objects: Vec<Value>,
}

pub fn profiles(
    root: &Path,
    chart: &Path,
    work: &Path,
    tools: &impl Tools,
) -> Result<Vec<Profile>> {
    let values = root.join("deploy/values.yaml");
    let release = product_name(&values)?;
    let mut profiles = vec![render(
        tools,
        chart,
        "values".to_owned(),
        &release,
        DEFAULT_NAMESPACE,
        &values,
    )?];
    for overlay in overlays(root)? {
        let name = overlay
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let built = stdout_of(
            tools,
            "kustomize",
            &["build".to_owned(), overlay.display().to_string()],
        )?;
        let releases = documents(&built)?
            .into_iter()
            .filter(is_app_release)
            .collect::<Vec<_>>();
        if releases.is_empty() {
            anyhow::bail!("deploy/gitops/{name} renders no HelmRelease of the {CHART_NAME} chart");
        }
        for (index, helm_release) in releases.iter().enumerate() {
            let values_file = work.join(format!("values-{name}-{index}.json"));
            let release_values = helm_release
                .pointer("/spec/values")
                .cloned()
                .unwrap_or(Value::Null);
            fs::write(&values_file, serde_json::to_string(&release_values)?)
                .with_context(|| format!("writing {}", values_file.display()))?;
            let text = |pointer: &str| helm_release.pointer(pointer).and_then(Value::as_str);
            let release_name = text("/spec/releaseName")
                .or_else(|| text("/metadata/name"))
                .unwrap_or(DEFAULT_RELEASE);
            let namespace = text("/spec/targetNamespace")
                .or_else(|| text("/metadata/namespace"))
                .unwrap_or(DEFAULT_NAMESPACE);
            let label = if releases.len() == 1 {
                name.clone()
            } else {
                format!("{name}-{release_name}")
            };
            profiles.push(render(
                tools,
                chart,
                label,
                release_name,
                namespace,
                &values_file,
            )?);
        }
    }
    Ok(profiles)
}

fn render(
    tools: &impl Tools,
    chart: &Path,
    name: String,
    release: &str,
    namespace: &str,
    values: &Path,
) -> Result<Profile> {
    let args = [
        "template",
        release,
        &chart.display().to_string(),
        "--namespace",
        namespace,
        "--values",
        &values.display().to_string(),
    ]
    .map(str::to_owned);
    let text = stdout_of(tools, "helm", &args)
        .with_context(|| format!("rendering {CHART_NAME} for {name}"))?;
    Ok(Profile {
        name,
        namespace: namespace.to_owned(),
        objects: documents(&text)?,
    })
}

#[derive(Deserialize)]
struct ProductValues {
    product: Option<String>,
}

fn product_name(values: &Path) -> Result<String> {
    let text =
        fs::read_to_string(values).with_context(|| format!("reading {}", values.display()))?;
    let parsed: Option<ProductValues> =
        serde_yaml_ng::from_str(&text).with_context(|| format!("parsing {}", values.display()))?;
    Ok(parsed
        .and_then(|values| values.product)
        .unwrap_or_else(|| DEFAULT_RELEASE.to_owned()))
}

fn overlays(root: &Path) -> Result<Vec<PathBuf>> {
    let gitops = root.join("deploy/gitops");
    if !gitops.is_dir() {
        return Ok(Vec::new());
    }
    let mut found = Vec::new();
    for entry in fs::read_dir(&gitops).with_context(|| format!("reading {}", gitops.display()))? {
        let path = entry?.path();
        let kustomization = path.join("kustomization.yaml");
        let skipped = path
            .file_name()
            .is_some_and(|name| SKIPPED_OVERLAYS.iter().any(|skip| name == *skip));
        if skipped || !kustomization.is_file() {
            continue;
        }
        let text = fs::read_to_string(&kustomization)?;
        let parsed: Value = serde_yaml_ng::from_str(&text)
            .with_context(|| format!("parsing {}", kustomization.display()))?;
        if parsed.get("kind").and_then(Value::as_str) != Some("Component") {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

fn is_app_release(document: &Value) -> bool {
    document.get("kind").and_then(Value::as_str) == Some("HelmRelease")
        && document
            .pointer("/spec/chart/spec/chart")
            .and_then(Value::as_str)
            .and_then(|chart| Path::new(chart).file_name())
            .is_some_and(|name| name == CHART_NAME)
}

/// Every non-empty YAML document, with null fields dropped as the API server drops them.
pub fn documents(text: &str) -> Result<Vec<Value>> {
    let mut objects = Vec::new();
    for document in serde_yaml_ng::Deserializer::from_str(text) {
        let value = Value::deserialize(document).context("parsing a rendered document")?;
        let value = without_nulls(value);
        if value.get("kind").is_some() {
            objects.push(value);
        }
    }
    Ok(objects)
}

fn without_nulls(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(_, item)| !item.is_null())
                .map(|(key, item)| (key, without_nulls(item)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .filter(|item| !item.is_null())
                .map(without_nulls)
                .collect(),
        ),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_drop_nulls_and_empty_documents() -> Result<()> {
        let objects = documents(
            "---\n# only a comment\n---\nkind: Service\nmetadata:\n  name: a\n  labels: null\n",
        )?;
        assert_eq!(
            objects,
            [serde_json::json!({"kind": "Service", "metadata": {"name": "a"}})]
        );
        Ok(())
    }

    #[test]
    fn app_release_matches_the_chart_path_basename() {
        let release = serde_json::json!({"kind": "HelmRelease", "spec": {"chart": {"spec": {"chart": "./deploy/chart/baukit-app"}}}});
        let other = serde_json::json!({"kind": "HelmRelease", "spec": {"chart": {"spec": {"chart": "redis"}}}});
        assert!(is_app_release(&release));
        assert!(!is_app_release(&other));
    }
}
