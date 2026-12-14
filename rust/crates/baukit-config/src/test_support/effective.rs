use std::fmt;

use serde::{Serialize, de::DeserializeOwned};

use super::{environment_keys::sections, settings_text::settings_lines};
use crate::{ConfigLoader, Environment, LoadError, Validate, json_to_config_value, layers::Layers};

const DEPLOYED: [Environment; 2] = [Environment::Staging, Environment::Production];

/// The configuration of every environment as text for two snapshots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectiveConfig {
    /// Every setting of the local environment, and the problems that startup would report.
    pub settings: String,
    /// What an empty section changes, and what staging and production change.
    pub changes: String,
}

/// Describes the configuration a product runs with when nobody sets anything.
///
/// The text is for a snapshot test, so a changed default shows up in review, whether the change is
/// in the product or in a library. [`EffectiveConfig::changes`] covers configuration files that have
/// a section header without any key, in each environment.
///
/// `loader` builds the product's loader for one environment. Process variables, dotenv, the local
/// file and secret files are left out. Values print through `Debug`, so a [`Secret`](crate::Secret)
/// or [`LiveSecret`](crate::LiveSecret) field prints as redacted.
///
/// ```
/// use baukit_config::{ConfigLoader, Validate, ValidationErrors, test_support::effective_config};
/// use serde::{Deserialize, Serialize};
///
/// #[derive(Debug, Deserialize, Serialize)]
/// #[serde(default)]
/// struct Product {
///     greeting: String,
/// }
///
/// impl Default for Product {
///     fn default() -> Self {
///         Self { greeting: "hello".to_owned() }
///     }
/// }
///
/// impl Validate for Product {
///     fn validate(&self) -> Result<(), ValidationErrors> {
///         Ok(())
///     }
/// }
///
/// let config = effective_config::<Product>(|environment| ConfigLoader::new("notes", environment))?;
/// assert!(config.settings.contains("product.greeting = \"hello\""));
/// # Ok::<(), baukit_config::LoadError>(())
/// ```
///
/// # Errors
///
/// Returns the error of `loader`, or of the configuration without any setting.
pub fn effective_config<T>(
    loader: impl Fn(Environment) -> Result<ConfigLoader, LoadError>,
) -> Result<EffectiveConfig, LoadError>
where
    T: Default + Validate + Serialize + DeserializeOwned + fmt::Debug,
{
    let sections = sections::<T>()?;
    let local_loader = loader(Environment::Local)?;
    let local = describe::<T>(&local_loader, None)?;
    let local_sections = empty_sections::<T>(&local_loader, &local, &sections);
    let mut text = format!(
        "# local\n\n## empty sections that change nothing\n\n{}\n{}",
        local_sections.unchanged().join("\n"),
        changed_text(local_sections.changed())
    );
    for environment in DEPLOYED {
        let loader = loader(environment)?;
        let deployed = describe::<T>(&loader, None)?;
        text.push_str(&format!(
            "\n# {environment}, compared with local\n\n{}\n",
            changes(&local, &deployed).join("\n")
        ));
        let deployed_sections = empty_sections::<T>(&loader, &deployed, &sections);
        let different: Vec<_> = deployed_sections.not_in(&local_sections).collect();
        text.push_str(if different.is_empty() {
            "\nEmpty sections change the same as in local.\n"
        } else {
            "\nEmpty sections change the same as in local, except:\n"
        });
        text.push_str(&changed_text(different.into_iter()));
    }
    Ok(EffectiveConfig {
        settings: local.join("\n"),
        changes: text,
    })
}

/// What a section header without any key changes, for each section.
struct EmptySections(Vec<(String, Vec<String>)>);

impl EmptySections {
    fn unchanged(&self) -> Vec<String> {
        self.0
            .iter()
            .filter(|(_, changes)| changes.is_empty())
            .map(|(section, _)| format!("[{section}]"))
            .collect()
    }

    fn changed(&self) -> impl Iterator<Item = &(String, Vec<String>)> {
        self.0.iter().filter(|(_, changes)| !changes.is_empty())
    }

    fn not_in(&self, other: &Self) -> impl Iterator<Item = &(String, Vec<String>)> {
        self.0.iter().filter(|section| !other.0.contains(section))
    }
}

fn changed_text<'a>(sections: impl Iterator<Item = &'a (String, Vec<String>)>) -> String {
    sections
        .map(|(section, changes)| {
            let changes = if changes.is_empty() {
                "changes nothing".to_owned()
            } else {
                changes.join("\n")
            };
            format!("\n## empty [{section}]\n\n{changes}\n")
        })
        .collect()
}

fn empty_sections<T>(
    loader: &ConfigLoader,
    without: &[String],
    sections: &[String],
) -> EmptySections
where
    T: Default + Validate + Serialize + DeserializeOwned + fmt::Debug,
{
    let changes_of = |section: &String| match describe::<T>(loader, Some(section)) {
        Ok(with) => changes(without, &with),
        Err(error) => vec![format!("fails to load: {error}")],
    };
    EmptySections(
        sections
            .iter()
            .map(|section| (section.clone(), changes_of(section)))
            .collect(),
    )
}

fn describe<T>(loader: &ConfigLoader, section: Option<&String>) -> Result<Vec<String>, LoadError>
where
    T: Default + Validate + Serialize + DeserializeOwned + fmt::Debug,
{
    let file = section.map_or_else(serde_json::Map::new, |section| {
        nested(section, serde_json::Value::Object(serde_json::Map::new()))
    });
    let (config, problems) = isolated::<T>(loader, file, [])?.inspect::<T>()?;
    let mut lines = settings_lines(&config);
    lines.retain(|line| !line.starts_with("unknown_keys"));
    lines.extend(
        problems
            .iter()
            .map(|problem| format!("refuses to start: {problem}")),
    );
    Ok(lines)
}

pub(super) fn isolated<T: Default + Serialize>(
    loader: &ConfigLoader,
    file: serde_json::Map<String, serde_json::Value>,
    variables: impl IntoIterator<Item = (String, String)>,
) -> Result<Layers, LoadError> {
    let origin = Some("local file".to_owned());
    let file = file
        .into_iter()
        .map(|(key, value)| (key, json_to_config_value(value, origin.as_ref())))
        .collect();
    Layers::isolated::<T>(loader, file, variables.into_iter().collect())
}

/// The table in which the dotted `path` holds `value`.
pub(super) fn nested(
    path: &str,
    value: serde_json::Value,
) -> serde_json::Map<String, serde_json::Value> {
    let (key, value) = match path.split_once('.') {
        Some((key, rest)) => (key, serde_json::Value::Object(nested(rest, value))),
        None => (path, value),
    };
    serde_json::Map::from_iter([(key.to_owned(), value)])
}

fn changes(before: &[String], after: &[String]) -> Vec<String> {
    let removed = before
        .iter()
        .filter(|line| !after.contains(line))
        .map(|line| format!("- {line}"));
    let added = after
        .iter()
        .filter(|line| !before.contains(line))
        .map(|line| format!("+ {line}"));
    removed.chain(added).collect()
}
