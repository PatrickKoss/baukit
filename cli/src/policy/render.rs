use std::{fs, path::Path};

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value;

use super::{
    overlay::{self, OverlayContext},
    tools::{Tools, stdout_of},
    values,
};

const DEFAULT_RELEASE: &str = "product";
const DEFAULT_NAMESPACE: &str = "product";
/// A product release pins every image by digest; values files carry placeholder tags.
pub const RELEASE_DIGEST: &str =
    "@sha256:0000000000000000000000000000000000000000000000000000000000000000";
const POD_SPEC_POINTERS: [&str; 3] = [
    "/spec",
    "/spec/template/spec",
    "/spec/jobTemplate/spec/template/spec",
];
const CONTAINER_KEYS: [&str; 2] = ["containers", "initContainers"];

/// One set of objects for `kyverno apply`: the `deploy/values.yaml` render, a namespace of an
/// overlay or a namespace of a dump.
#[derive(Debug)]
pub struct Profile {
    pub name: String,
    pub namespace: String,
    pub objects: Vec<Value>,
    /// The tenant policies select the namespace, and the bundle checks run.
    pub tenant: bool,
    /// The backup check runs: a render shows every backup the product declares, a dump may not.
    pub rendered: bool,
}

/// The profiles to check and the notes about what was left out.
#[derive(Debug, Default)]
pub struct Profiles {
    pub profiles: Vec<Profile>,
    pub notes: Vec<String>,
}

pub fn profiles<T: Tools>(context: &OverlayContext<'_, T>) -> Result<Profiles> {
    let mut found = Profiles::default();
    if context.root.join(values::VALUES).is_file() {
        let app = values::app_values(context.root, context.siblings)?;
        found.notes = app.notes;
        if let Some(app_values) = app.values {
            let release = AppRelease {
                name: app_values
                    .get("product")
                    .and_then(Value::as_str)
                    .unwrap_or(DEFAULT_RELEASE),
                namespace: DEFAULT_NAMESPACE,
                values: &app_values,
            };
            let values_file = context.work.join("values-values.json");
            let objects = render_app(context.tools, context.chart, &values_file, &release)
                .context("rendering baukit-app for values")?;
            found.profiles.push(Profile {
                name: "values".to_owned(),
                namespace: DEFAULT_NAMESPACE.to_owned(),
                objects,
                tenant: true,
                rendered: true,
            });
        }
    }
    overlay::add_profiles(context, &mut found)?;
    Ok(found)
}

/// One installation of the `baukit-app` chart.
pub struct AppRelease<'a> {
    pub name: &'a str,
    pub namespace: &'a str,
    pub values: &'a Value,
}

/// The objects of the release, with the image digests a release pins.
pub fn render_app(
    tools: &impl Tools,
    chart: &Path,
    values_file: &Path,
    release: &AppRelease<'_>,
) -> Result<Vec<Value>> {
    fs::write(values_file, serde_json::to_string(release.values)?)
        .with_context(|| format!("writing {}", values_file.display()))?;
    let args = [
        "template",
        release.name,
        &chart.display().to_string(),
        "--namespace",
        release.namespace,
        "--values",
        &values_file.display().to_string(),
    ]
    .map(str::to_owned);
    let mut objects = documents(&stdout_of(tools, "helm", &args)?)?;
    for object in &mut objects {
        pin_release_digests(object);
    }
    Ok(objects)
}

/// Every non-empty YAML document, with null fields dropped as the API server drops them. The values
/// of a `HelmRelease` keep theirs, because a null there takes a default of the chart away.
pub fn documents(text: &str) -> Result<Vec<Value>> {
    let mut objects = Vec::new();
    for document in serde_yaml_ng::Deserializer::from_str(text) {
        let value = Value::deserialize(document).context("parsing a rendered document")?;
        let value = without_nulls_in_fields(value);
        if value.get("kind").is_some() {
            objects.push(value);
        }
    }
    Ok(objects)
}

fn without_nulls_in_fields(mut object: Value) -> Value {
    let values = (object.get("kind").and_then(Value::as_str) == Some("HelmRelease"))
        .then(|| object.pointer_mut("/spec/values").map(Value::take))
        .flatten();
    let mut object = without_nulls(object);
    if let Some(values) = values.filter(|values| !values.is_null())
        && let Some(spec) = object.get_mut("spec").and_then(Value::as_object_mut)
    {
        spec.insert("values".to_owned(), values);
    }
    object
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

fn pin_release_digests(object: &mut Value) {
    for pointer in POD_SPEC_POINTERS {
        let Some(spec) = object.pointer_mut(pointer) else {
            continue;
        };
        for key in CONTAINER_KEYS {
            let Some(containers) = spec.get_mut(key).and_then(Value::as_array_mut) else {
                continue;
            };
            for container in containers {
                if let Some(image) = container.get_mut("image")
                    && let Some(text) = image.as_str()
                    && !text.is_empty()
                    && !text.contains("@sha256:")
                {
                    *image = Value::String(format!("{text}{RELEASE_DIGEST}"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn documents_drop_nulls_and_empty_documents() -> Result<()> {
        let objects = documents(
            "---\n# only a comment\n---\nkind: Service\nmetadata:\n  name: a\n  labels: null\n",
        )?;
        assert_eq!(
            objects,
            [json!({"kind": "Service", "metadata": {"name": "a"}})]
        );
        Ok(())
    }

    #[test]
    fn a_release_keeps_the_nulls_that_take_chart_defaults_away() -> Result<()> {
        let objects = documents(
            "kind: HelmRelease\nmetadata: {labels: null}\nspec:\n  chart: null\n  values: {limits: {cpu: null}}\n",
        )?;
        assert_eq!(
            objects,
            [json!({
                "kind": "HelmRelease",
                "metadata": {},
                "spec": {"values": {"limits": {"cpu": null}}},
            })]
        );
        Ok(())
    }

    #[test]
    fn pins_tags_and_keeps_digests() {
        let mut object = json!({"spec": {"template": {"spec": {"containers": [{"image": "ghcr.io/a:1"}, {"image": "ghcr.io/b@sha256:ab"}]}}}});
        pin_release_digests(&mut object);
        assert_eq!(
            object.pointer("/spec/template/spec/containers/0/image"),
            Some(&json!(format!("ghcr.io/a:1{RELEASE_DIGEST}")))
        );
        assert_eq!(
            object.pointer("/spec/template/spec/containers/1/image"),
            Some(&json!("ghcr.io/b@sha256:ab"))
        );
    }
}
