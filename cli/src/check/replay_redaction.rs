use std::{collections::BTreeSet, path::Path};

use anyhow::{Context as _, Result};

use super::{CheckContext, Finding, Rule, relative, walk};
use crate::compliance::inventory::{self, model::Category};

const NAME: &str = "replay-redaction";
const CONFIG_DIRECTORY: &str = "config";
const REPLAY_SECTION: &str = "replay";
const REDACT_FIELDS: &str = "redact_fields";

/// When a product configures `[replay]` capture, its `redact_fields` list covers every column
/// `data-inventory.toml` classifies as personal or as a credential, so a cassette never keeps
/// one in the clear.
pub struct ReplayRedaction;

impl Rule for ReplayRedaction {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let Some(inventory) = inventory::read(context.root)? else {
            return Ok(Vec::new());
        };
        let configs = replay_configs(context.root)?;
        let Some((first_path, _)) = configs.first() else {
            return Ok(Vec::new());
        };
        let listed: BTreeSet<String> = configs
            .iter()
            .flat_map(|(_, fields)| fields.iter().map(|field| normalize_field(field)))
            .collect();
        let path = relative(context.root, first_path);
        Ok(inventory
            .tables
            .iter()
            .flat_map(|(table, entry)| {
                entry
                    .columns
                    .iter()
                    .map(move |(column, classification)| (table, column, classification))
            })
            .filter(|(_, _, column)| column.personal || column.category == Category::Credential)
            .filter(|(_, column, _)| !listed.contains(&normalize_field(column)))
            .map(|(table, column, classification)| {
                let kind = if classification.category == Category::Credential {
                    "a credential"
                } else {
                    "personal"
                };
                Finding::error(
                    NAME,
                    &path,
                    format!(
                        "`{table}.{column}` is {kind} in {} but missing from \
                         [{REPLAY_SECTION}] {REDACT_FIELDS}; add `{column}` so cassettes keep \
                         only its keyed hash",
                        inventory::INVENTORY_PATH
                    ),
                )
            })
            .collect())
    }
}

/// Every `config/*.toml` file with a `[replay]` section, with its `redact_fields`.
fn replay_configs(root: &Path) -> Result<Vec<(std::path::PathBuf, Vec<String>)>> {
    let mut configs = Vec::new();
    for path in walk::files(root, is_config_file)? {
        let Some(text) = walk::read_text(&path)? else {
            continue;
        };
        let parsed: toml::Table = toml::from_str(&text)
            .with_context(|| format!("failed to parse {}", relative(root, &path)))?;
        let Some(replay) = parsed.get(REPLAY_SECTION).and_then(toml::Value::as_table) else {
            continue;
        };
        let fields = replay
            .get(REDACT_FIELDS)
            .and_then(toml::Value::as_array)
            .map(|fields| {
                fields
                    .iter()
                    .filter_map(toml::Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        configs.push((path, fields));
    }
    Ok(configs)
}

fn is_config_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "toml")
        && path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|directory| directory == CONFIG_DIRECTORY)
}

/// Matches `baukit_http::capture::normalize_field`: lowercase, without `_` and `-`.
fn normalize_field(name: &str) -> String {
    name.chars()
        .filter(|character| !matches!(character, '_' | '-'))
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::check::{CheckConfig, CheckOptions};

    const INVENTORY: &str = r#"
[processing]
controller = "Example"
contact = "privacy@example.com"
data_subjects = "users"

[purposes.service]
description = "Run the service."
store = "app-functionality"

[tables.accounts]
purpose = "service"
retention = "for the life of the account"

[tables.accounts.columns]
id = { category = "identifier", personal = false }
email = { category = "email", personal = true }
display_name = { category = "name", personal = true }
api_token = { category = "credential", personal = false }
created_at = { category = "operational", personal = false }
"#;

    fn findings(config: Option<&str>) -> Vec<Finding> {
        let root = tempfile::tempdir().expect("tempdir");
        fs::write(root.path().join(inventory::INVENTORY_PATH), INVENTORY).expect("inventory");
        if let Some(config) = config {
            let directory = root.path().join("backend").join(CONFIG_DIRECTORY);
            fs::create_dir_all(&directory).expect("config dir");
            fs::write(directory.join("local.toml"), config).expect("config");
        }
        let check_config = CheckConfig::default();
        let context = CheckContext {
            root: root.path(),
            config: &check_config,
            options: CheckOptions::default(),
        };
        ReplayRedaction.run(&context).expect("runs")
    }

    #[test]
    fn a_personal_or_secret_column_missing_from_the_list_fails() {
        let found = findings(Some(
            "[replay]\ncapture = true\nredact_fields = [\"email\"]\n",
        ));
        let messages: Vec<&str> = found
            .iter()
            .map(|finding| finding.message.as_str())
            .collect();
        assert_eq!(found.len(), 2, "{messages:?}");
        assert!(messages[0].contains("`accounts.api_token` is a credential"));
        assert!(messages[1].contains("`accounts.display_name` is personal"));
        assert_eq!(found[0].path.as_deref(), Some("backend/config/local.toml"));
    }

    #[test]
    fn a_complete_list_passes_and_matches_camel_case_names() {
        let config = "[replay]\nredact_fields = [\"email\", \"displayName\", \"apiToken\"]\n";
        assert!(findings(Some(config)).is_empty());
    }

    #[test]
    fn a_product_without_replay_configuration_is_not_checked() {
        assert!(findings(None).is_empty());
        assert!(findings(Some("[auth]\nprovider = \"oidc\"\n")).is_empty());
    }
}
