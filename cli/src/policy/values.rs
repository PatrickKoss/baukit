//! The baukit-app values inside a product's `deploy/values.yaml`. An umbrella `deploy/Chart.yaml`
//! names the baukit-app dependency, so its values sit under the dependency's alias. Without one,
//! the file is baukit-app's values, minus top-level keys that belong to a sibling chart: a
//! `deploy/<key>-chart` directory, or a key listed in `[policy] sibling-values`. Any other unknown
//! key reaches helm, whose schema rejects it.

use std::{collections::BTreeSet, fs, path::Path};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Map, Value};

const APP_CHART: &str = "baukit-app";
const UMBRELLA: &str = "deploy/Chart.yaml";
pub const VALUES: &str = "deploy/values.yaml";

/// The values helm renders baukit-app with, or `None` when the umbrella chart has no baukit-app
/// dependency.
#[derive(Debug, Default)]
pub struct AppValues {
    pub values: Option<Value>,
    pub notes: Vec<String>,
}

#[derive(Deserialize)]
struct Umbrella {
    #[serde(default)]
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    alias: Option<String>,
}

pub fn app_values(root: &Path, declared_siblings: &[String]) -> Result<AppValues> {
    let values = read_yaml(&root.join(VALUES))?;
    let umbrella = root.join(UMBRELLA);
    if umbrella.is_file()
        && let Value::Object(top) = values
    {
        return umbrella_values(&umbrella, top);
    }
    let (values, note) = without_siblings(root, VALUES, values, declared_siblings);
    Ok(AppValues {
        values: Some(values),
        notes: note.into_iter().collect(),
    })
}

fn umbrella_values(umbrella: &Path, mut top: Map<String, Value>) -> Result<AppValues> {
    let chart: Umbrella = serde_json::from_value(read_yaml(umbrella)?)
        .with_context(|| format!("reading the dependencies of {}", umbrella.display()))?;
    let Some(dependency) = chart
        .dependencies
        .into_iter()
        .find(|dependency| dependency.name == APP_CHART)
    else {
        return Ok(AppValues {
            values: None,
            notes: vec![format!(
                "{UMBRELLA} has no {APP_CHART} dependency, so {VALUES} renders no {APP_CHART} chart"
            )],
        });
    };
    let key = dependency.alias.unwrap_or(dependency.name);
    let Some(subtree) = top.remove(&key) else {
        bail!("{VALUES} has no `{key}` values for the {APP_CHART} dependency in {UMBRELLA}");
    };
    Ok(AppValues {
        values: Some(subtree),
        notes: vec![format!(
            "{VALUES} renders {APP_CHART} from its `{key}` values, as {UMBRELLA} declares"
        )],
    })
}

/// The values of `source` without the keys of sibling charts, and a note that names them.
pub fn without_siblings(
    root: &Path,
    source: &str,
    values: Value,
    declared: &[String],
) -> (Value, Option<String>) {
    let Value::Object(mut top) = values else {
        return (values, None);
    };
    let declared: BTreeSet<&str> = declared.iter().map(String::as_str).collect();
    let siblings: Vec<String> = top
        .keys()
        .filter(|key| {
            declared.contains(key.as_str()) || root.join(format!("deploy/{key}-chart")).is_dir()
        })
        .cloned()
        .collect();
    for key in &siblings {
        top.remove(key);
    }
    let note = (!siblings.is_empty()).then(|| {
        format!(
            "{source} holds values for sibling charts under {}, which {APP_CHART} does not read",
            siblings.join(", ")
        )
    });
    (Value::Object(top), note)
}

fn read_yaml(path: &Path) -> Result<Value> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let value: Option<Value> =
        serde_yaml_ng::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    Ok(value.unwrap_or_else(|| Value::Object(Map::new())))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn product(files: &[(&str, &str)]) -> Result<tempfile::TempDir> {
        let root = tempfile::tempdir()?;
        for (path, text) in files {
            let path = root.path().join(path);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, text)?;
        }
        Ok(root)
    }

    #[test]
    fn an_aliased_dependency_selects_its_subtree() -> Result<()> {
        let root = product(&[
            (
                UMBRELLA,
                "dependencies:\n  - name: redis\n  - name: baukit-app\n    alias: application\n",
            ),
            (
                VALUES,
                "redis:\n  enabled: true\napplication:\n  product: shop\n",
            ),
        ])?;
        let values = app_values(root.path(), &[])?;
        assert_eq!(values.values, Some(json!({"product": "shop"})));
        assert_eq!(values.notes.len(), 1);
        Ok(())
    }

    #[test]
    fn a_dependency_without_alias_uses_the_chart_name() -> Result<()> {
        let root = product(&[
            (UMBRELLA, "dependencies:\n  - name: baukit-app\n"),
            (VALUES, "baukit-app:\n  product: shop\n"),
        ])?;
        let values = app_values(root.path(), &[])?;
        assert_eq!(values.values, Some(json!({"product": "shop"})));
        Ok(())
    }

    #[test]
    fn a_missing_subtree_is_an_error() -> Result<()> {
        let root = product(&[
            (
                UMBRELLA,
                "dependencies:\n  - name: baukit-app\n    alias: application\n",
            ),
            (VALUES, "aplication:\n  product: shop\n"),
        ])?;
        let error = app_values(root.path(), &[])
            .err()
            .context("expected an error")?;
        assert!(
            error.to_string().contains("no `application` values"),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn an_umbrella_without_baukit_app_renders_nothing() -> Result<()> {
        let root = product(&[
            (UMBRELLA, "dependencies:\n  - name: redis\n"),
            (VALUES, "redis: {}\n"),
        ])?;
        let values = app_values(root.path(), &[])?;
        assert_eq!(values.values, None);
        assert_eq!(values.notes.len(), 1);
        Ok(())
    }

    #[test]
    fn chart_directories_and_declared_keys_are_siblings_and_others_stay() -> Result<()> {
        let root = product(&[
            ("deploy/executor-chart/templates/x.yaml", ""),
            (VALUES, "product: shop\nexecutor: {}\nsuite: {}\napii: {}\n"),
        ])?;
        let values = app_values(root.path(), &["suite".to_owned()])?;
        assert_eq!(
            values.values,
            Some(json!({"product": "shop", "apii": {}})),
            "an undeclared key stays for the schema to reject"
        );
        assert_eq!(
            values.notes,
            [format!(
                "{VALUES} holds values for sibling charts under executor, suite, which baukit-app does not read"
            )]
        );
        Ok(())
    }
}
