use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use config::{Value, ValueKind};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value as Json, json};
use thiserror::Error;

use super::{
    effective::{isolated, nested},
    schema::{Shape, shape_at},
};
use crate::{ConfigLoader, LoadError, STANDARD_KEYS, layers::StandardConfig};

/// The loader reads the environment before any other source, so no variable of this path exists.
const BOOTSTRAP_KEY: &str = "environment";
const MAP_KEY: &str = "probe";
const TEXT_SAMPLES: [&str; 7] = [
    "baukit-probe",
    "https://probe.example/",
    "127.0.0.1",
    "1",
    "2026-01-02",
    "2026-01-02T03:04:05Z",
    "01890a5d-ac96-774b-bcce-b302099a8057",
];

/// Checks that every setting of a product can be set through its environment variable.
///
/// The settings come from the configuration type: the fields its `Deserialize` reads and the keys
/// its `Default` serializes. For each one the check sets the variable, loads, and compares the
/// result with the same value from a configuration file. A `Vec` field without
/// [`ConfigLoader::environment_collection`] fails, and so does a renamed field that only a file
/// can reach.
#[derive(Debug)]
pub struct EnvironmentKeys {
    loader: ConfigLoader,
    samples: BTreeMap<String, Json>,
    exemptions: BTreeMap<String, String>,
}

/// The settings that [`EnvironmentKeys::check`] found fault with.
#[derive(Debug, Error)]
pub enum EnvironmentKeysError {
    /// The configuration does not load without any setting.
    #[error(transparent)]
    Load(#[from] LoadError),
    /// Every problem, one per line.
    #[error("settings do not load from the environment:\n- {}", .0.join("\n- "))]
    Problems(Vec<String>),
}

impl EnvironmentKeys {
    /// Uses the product's own loader, so its registered collections count.
    pub fn new(loader: ConfigLoader) -> Self {
        Self {
            loader,
            samples: BTreeMap::new(),
            exemptions: BTreeMap::new(),
        }
    }

    /// Gives a valid value for a setting whose type accepts none of the built-in samples.
    #[must_use]
    pub fn sample(mut self, path: impl Into<String>, value: Json) -> Self {
        self.samples.insert(path.into(), value);
        self
    }

    /// Accepts a setting that the environment cannot set, and says why.
    ///
    /// The check fails when the reason is blank, or when the setting does load.
    #[must_use]
    pub fn exempt(mut self, path: impl Into<String>, reason: impl Into<String>) -> Self {
        self.exemptions.insert(path.into(), reason.into());
        self
    }

    /// Checks every setting and returns the paths that load from the environment.
    ///
    /// # Errors
    ///
    /// [`EnvironmentKeysError::Problems`] lists each setting that cannot be set, each sample,
    /// exemption or [`ConfigLoader::allow_outside_local`] entry for a setting that does not exist,
    /// and each exemption that is not needed or has no reason.
    pub fn check<T>(self) -> Result<Vec<String>, EnvironmentKeysError>
    where
        T: Default + Serialize + DeserializeOwned + fmt::Debug,
    {
        let settings = settings::<T>()?;
        let known: BTreeSet<&str> = settings
            .iter()
            .flat_map(|setting| setting.keys.iter().map(|key| key.path.as_str()))
            .collect();
        let mut problems = self.unknown_paths(&known);
        let mut loaded = BTreeSet::new();
        for setting in &settings {
            let result = self.try_setting::<T>(setting, &settings);
            for key in &setting.keys {
                match (&result, self.exemptions.get(&key.path)) {
                    (Ok(()), None) => {
                        loaded.insert(key.path.clone());
                    }
                    (Ok(()), Some(_)) => {
                        problems.push(format!("{}: loads, so drop its exemption", key.path));
                    }
                    (Err(_), Some(reason)) if reason.trim().is_empty() => {
                        problems.push(format!("{}: the exemption has no reason", key.path));
                    }
                    (Err(_), Some(_)) => {}
                    (Err(problem), None) => problems.push(format!("{}: {problem}", key.path)),
                }
            }
        }
        if problems.is_empty() {
            Ok(loaded.into_iter().collect())
        } else {
            Err(EnvironmentKeysError::Problems(problems))
        }
    }

    fn unknown_paths(&self, known: &BTreeSet<&str>) -> Vec<String> {
        let lowered: BTreeSet<String> = known.iter().map(|path| path.to_lowercase()).collect();
        let named = self.samples.keys().chain(self.exemptions.keys());
        let allowed = self.loader.allowed_outside_local.keys();
        named
            .filter(|path| !known.contains(path.as_str()))
            .chain(allowed.filter(|path| !lowered.contains(*path)))
            .map(|path| format!("{path}: no such setting"))
            .collect()
    }

    /// Looks for a value the type accepts from a file, then loads the same value from variables.
    ///
    /// A key whose section has required siblings is accepted only together with them.
    fn try_setting<T>(&self, setting: &Setting, all: &[Setting]) -> Result<(), String>
    where
        T: Default + Serialize + DeserializeOwned + fmt::Debug,
    {
        let alone: Vec<&Key> = setting.keys.iter().collect();
        let siblings: Vec<&Key> = all
            .iter()
            .filter(|other| other.parent() == setting.parent())
            .flat_map(|other| &other.keys)
            .collect();
        let mut refusal = "no sample value".to_owned();
        for keys in [alone, siblings] {
            let rounds = keys.iter().map(|key| self.samples_of(key).len()).max();
            for round in 0..rounds.unwrap_or_default() {
                let values: Vec<(&str, Json)> = keys
                    .iter()
                    .filter_map(|key| {
                        let samples = self.samples_of(key);
                        let sample = samples.get(round).or(samples.last())?;
                        Some((key.path.as_str(), sample.clone()))
                    })
                    .collect();
                match self.load_from_file::<T>(&values) {
                    Ok(expected) => return self.load_from_variables::<T>(&values, &expected),
                    Err(error) => refusal = error.to_string(),
                }
            }
        }
        Err(format!(
            "accepts none of the sample values, give one with `sample` ({refusal})"
        ))
    }

    fn samples_of(&self, key: &Key) -> Vec<Json> {
        self.samples
            .get(&key.path)
            .map_or_else(|| key.samples.clone(), |sample| vec![sample.clone()])
    }

    fn load_from_file<T>(&self, values: &[(&str, Json)]) -> Result<Loaded, LoadError>
    where
        T: Default + Serialize + DeserializeOwned + fmt::Debug,
    {
        let mut file = Map::new();
        for (path, value) in values {
            merge(&mut file, nested(path, value.clone()));
        }
        Loaded::of::<T>(&self.loader, file, Vec::new())
    }

    fn load_from_variables<T>(
        &self,
        values: &[(&str, Json)],
        expected: &Loaded,
    ) -> Result<(), String>
    where
        T: Default + Serialize + DeserializeOwned + fmt::Debug,
    {
        let variables: Vec<(String, String)> = values
            .iter()
            .map(|(path, value)| (self.variable(path), variable_text(value)))
            .collect();
        let actual = Loaded::of::<T>(&self.loader, Map::new(), variables).map_err(|error| {
            let hint = if values.iter().any(|(_, value)| value.is_array()) {
                ", register it with `environment_collection`"
            } else {
                ""
            };
            format!("does not load from its variable{hint} ({error})")
        })?;
        for (path, _) in values {
            let reached = actual
                .source(path)
                .zip(expected.source(path))
                .is_some_and(|(from_variable, from_file)| same_value(from_variable, from_file));
            if !reached {
                return Err(format!("{} does not reach it", self.variable(path)));
            }
        }
        if actual.settings != expected.settings {
            return Err("reads a different value from its variable than from a file".to_owned());
        }
        Ok(())
    }

    fn variable(&self, path: &str) -> String {
        format!(
            "{}__{}",
            self.loader.environment_prefix(),
            path.replace('.', "__").to_uppercase()
        )
    }
}

/// A loaded configuration and the merged sources it came from.
///
/// The sources show a secret's value, which the configuration redacts.
struct Loaded {
    settings: Vec<String>,
    sources: Value,
}

impl Loaded {
    fn of<T>(
        loader: &ConfigLoader,
        file: Map<String, Json>,
        variables: Vec<(String, String)>,
    ) -> Result<Self, LoadError>
    where
        T: Default + Serialize + DeserializeOwned + fmt::Debug,
    {
        let layers = isolated::<T>(loader, file, variables)?;
        Ok(Self {
            settings: lines_in_any_order(&layers.load_unchecked::<T>()?),
            sources: layers.merged()?.cache,
        })
    }

    fn source(&self, path: &str) -> Option<&Value> {
        let mut value = &self.sources;
        for key in path.split('.') {
            let ValueKind::Table(table) = &value.kind else {
                return None;
            };
            value = table.get(key)?;
        }
        Some(value)
    }
}

/// Equal for the same text of each scalar, because a variable holds `7` as text and a file as a
/// number. The keys of a table have no order.
fn same_value(left: &Value, right: &Value) -> bool {
    match (&left.kind, &right.kind) {
        (ValueKind::Table(left), ValueKind::Table(right)) => {
            left.len() == right.len()
                && left.iter().all(|(key, value)| {
                    right.get(key).is_some_and(|other| same_value(value, other))
                })
        }
        (ValueKind::Array(left), ValueKind::Array(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| same_value(left, right))
        }
        _ => left.to_string() == right.to_string(),
    }
}

/// Equal for equal settings, also when a `HashMap` iterates in another order.
fn lines_in_any_order(settings: &impl fmt::Debug) -> Vec<String> {
    let mut lines: Vec<String> = format!("{settings:#?}")
        .lines()
        .map(str::to_owned)
        .collect();
    lines.sort_unstable();
    lines
}

fn merge(target: &mut Map<String, Json>, source: Map<String, Json>) {
    for (key, value) in source {
        match (target.get_mut(&key), value) {
            (Some(Json::Object(existing)), Json::Object(value)) => merge(existing, value),
            (_, value) => {
                target.insert(key, value);
            }
        }
    }
}

fn variable_text(value: &Json) -> String {
    match value {
        Json::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Keys that are set together: one, or the keys of one variant of a tagged enum.
struct Setting {
    keys: Vec<Key>,
}

impl Setting {
    fn parent(&self) -> Option<&str> {
        let key = self.keys.first()?;
        key.path.rsplit_once('.').map(|(parent, _)| parent)
    }
}

struct Key {
    path: String,
    samples: Vec<Json>,
}

#[derive(Default)]
struct Found {
    settings: Vec<Setting>,
    sections: Vec<String>,
}

/// The paths of every section, including the optional ones.
pub(super) fn sections<T>() -> Result<Vec<String>, LoadError>
where
    T: Default + Serialize + DeserializeOwned,
{
    Ok(walk_all::<T>()?.sections)
}

fn settings<T>() -> Result<Vec<Setting>, LoadError>
where
    T: Default + Serialize + DeserializeOwned,
{
    Ok(walk_all::<T>()?.settings)
}

fn walk_all<T>() -> Result<Found, LoadError>
where
    T: Default + Serialize + DeserializeOwned,
{
    let defaults = serde_json::to_value(T::default()).map_err(LoadError::ProductDefaults)?;
    let mut found = Found::default();
    let standard = children(&shape_at::<StandardConfig>(&[]), None);
    for key in standard.iter().filter(|key| *key != BOOTSTRAP_KEY) {
        walk::<StandardConfig>(std::slice::from_ref(key), None, &mut found);
    }
    for key in children(&shape_at::<T>(&[]), Some(&defaults)) {
        if !STANDARD_KEYS.contains(&key.as_str()) {
            let default = defaults.get(&key);
            walk::<T>(&[key], default, &mut found);
        }
    }
    Ok(found)
}

/// The fields the type names, and the keys only its default shows, such as flattened ones.
fn children(shape: &Shape, default: Option<&Json>) -> Vec<String> {
    let mut keys = match shape {
        Shape::Section(fields) => fields.clone(),
        _ => Vec::new(),
    };
    for key in default
        .and_then(Json::as_object)
        .into_iter()
        .flat_map(Map::keys)
    {
        if !keys.contains(key) {
            keys.push(key.clone());
        }
    }
    keys
}

fn walk<T: DeserializeOwned>(path: &[String], default: Option<&Json>, found: &mut Found) {
    let dotted = path.join(".");
    let shape = shape_at::<T>(path);
    let samples = match shape {
        Shape::Tagged { tag, variants } => {
            found.sections.push(dotted.clone());
            found.settings.extend(variants.into_iter().map(|variant| {
                let selected = Key {
                    path: format!("{dotted}.{tag}"),
                    samples: vec![json!(variant.name)],
                };
                let fields = variant.fields.iter().map(|field| Key {
                    path: format!("{dotted}.{field}"),
                    samples: text_samples(),
                });
                Setting {
                    keys: std::iter::once(selected).chain(fields).collect(),
                }
            }));
            return;
        }
        Shape::Section(_) | Shape::Map => {
            return walk_section::<T>(path, &shape, default, found);
        }
        Shape::Unknown if default.is_some_and(Json::is_object) => {
            return walk_section::<T>(path, &shape, default, found);
        }
        Shape::Unknown => match default {
            None | Some(Json::Null) => text_samples(),
            Some(Json::Bool(value)) => vec![json!(!value)],
            Some(value) => vec![value.clone()],
        },
        Shape::Bool => vec![json!(true)],
        Shape::Integer => vec![json!(7)],
        Shape::Float => vec![json!(1.5)],
        Shape::Text => text_samples(),
        Shape::Choice(variants) => variants.into_iter().map(Json::from).collect(),
        Shape::List => std::iter::once(json!([7]))
            .chain(TEXT_SAMPLES.iter().rev().map(|text| json!([text])))
            .rev()
            .collect(),
    };
    found.settings.push(Setting {
        keys: vec![Key {
            path: dotted,
            samples,
        }],
    });
}

fn walk_section<T: DeserializeOwned>(
    path: &[String],
    shape: &Shape,
    default: Option<&Json>,
    found: &mut Found,
) {
    found.sections.push(path.join("."));
    let child = |key: String| -> Vec<String> { path.iter().cloned().chain([key]).collect() };
    let keys = children(shape, default);
    if keys.is_empty() && *shape == Shape::Map {
        let sections = found.sections.len();
        walk::<T>(&child(MAP_KEY.to_owned()), None, found);
        found.sections.truncate(sections);
    }
    for key in keys {
        let default = default.and_then(|default| default.get(&key));
        walk::<T>(&child(key), default, found);
    }
}

fn text_samples() -> Vec<Json> {
    TEXT_SAMPLES.iter().map(|text| json!(text)).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use config::Value;

    use super::same_value;

    fn table(entries: &[(&str, i64)]) -> Value {
        entries
            .iter()
            .map(|(key, value)| ((*key).to_owned(), Value::from(*value)))
            .collect::<HashMap<_, _>>()
            .into()
    }

    fn list(items: &[i64]) -> Value {
        Value::from(items.to_vec())
    }

    #[test]
    fn values_are_the_same_when_every_scalar_has_the_same_text() {
        for (left, right, same) in [
            (Value::from(7), Value::from("7"), true),
            (Value::from(7), Value::from("8"), false),
            (
                table(&[("a", 1), ("b", 2)]),
                table(&[("b", 2), ("a", 1)]),
                true,
            ),
            (table(&[("a", 1)]), table(&[("a", 2)]), false),
            (table(&[("a", 1)]), table(&[("a", 1), ("b", 2)]), false),
            (list(&[1, 2]), list(&[1, 2]), true),
            (list(&[1, 2]), list(&[2, 1]), false),
            (list(&[1]), list(&[1, 2]), false),
        ] {
            assert_eq!(same_value(&left, &right), same, "{left} and {right}");
            assert_eq!(same_value(&right, &left), same, "{right} and {left}");
        }
    }
}
