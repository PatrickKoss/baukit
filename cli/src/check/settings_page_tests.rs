//! `docs/guide/check-settings.md` names exactly the keys that `CheckConfig` accepts. The keys come
//! from serde: it names the known keys of a table when it rejects an unknown one.

use std::{collections::BTreeSet, fs, path::Path};

use anyhow::{Context, Result, ensure};
use regex::Regex;
use serde::{Deserialize, Serialize};
use toml::{Table, Value};

use super::{RawSettings, RawWaiver, SHARED_KEYS};
use crate::check::{CheckConfig, comments::SuppressionKind};

const PAGE: &str = "docs/guide/check-settings.md";
const TEMPLATE: &str = "templates/common/baukit-check.toml";
const UNKNOWN: &str = "zzz-unknown";
/// Stands for a name the product chooses, such as a path or a table.
const PLACEHOLDER: &str = "<>";
const LIST: &str = "[]";
/// Starts the list of keys in the error of a check with shared settings.
const KNOWN_KEYS: &str = "; known keys: ";
const SUPPRESSION_KINDS: &str = "suppressions.max.<>";

fn repository_file(relative: &str) -> Result<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(relative);
    fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))
}

/// What `CheckConfig` says about a file that holds only `value`, at `path`.
fn rejection(path: &[String], value: Value) -> Option<String> {
    let file = path.iter().rev().fold(value, |inner, segment| {
        let (name, inner) = match segment.strip_suffix(LIST) {
            Some(name) => (name, Value::Array(vec![inner])),
            None => (segment.as_str(), inner),
        };
        Value::Table(Table::from_iter([(name.to_owned(), inner)]))
    });
    CheckConfig::deserialize(file)
        .err()
        .map(|error| error.message().to_owned())
}

fn quoted(text: &str) -> Vec<String> {
    text.split('`')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect()
}

/// The keys `rejected` lists as known, for a table that held an unknown one.
fn known_keys(rejected: &str) -> Vec<String> {
    if let Some((_, keys)) = rejected.split_once(KNOWN_KEYS) {
        return keys.split(", ").map(str::to_owned).collect();
    }
    if !rejected.contains(&format!("unknown field `{UNKNOWN}`"))
        && !rejected.contains(&format!("unknown variant `{UNKNOWN}`"))
    {
        return Vec::new();
    }
    rejected
        .rsplit_once("expected ")
        .map(|(_, keys)| quoted(keys))
        .unwrap_or_default()
}

/// The keys of a struct whose `#[serde(flatten)]` field keeps serde from listing them.
fn serialized_keys(value: &impl Serialize) -> Result<BTreeSet<String>> {
    let value = serde_json::to_value(value)?;
    let object = value.as_object().context("not a table")?;
    Ok(object.keys().cloned().collect())
}

fn waiver_keys() -> Result<BTreeSet<String>> {
    serialized_keys(&toml::from_str::<RawWaiver>("rule = \"r\"")?)
}

/// How `CheckConfig` rejects a table at `path` that holds an unknown key and every required one.
/// The flag says whether a key was required before the unknown one came up.
fn table_rejection(path: &[String]) -> (String, bool) {
    let mut table = Table::from_iter([(UNKNOWN.to_owned(), Value::Integer(1))]);
    loop {
        let rejected = rejection(path, Value::Table(table.clone())).unwrap_or_default();
        let required = rejected
            .contains("missing field `")
            .then(|| quoted(&rejected).pop())
            .flatten()
            .filter(|key| !table.contains_key(key));
        let Some(key) = required else {
            return (rejected, table.len() > 1);
        };
        table.insert(key, Value::String("any".to_owned()));
    }
}

#[derive(Default)]
struct ParsedKeys {
    paths: BTreeSet<String>,
    /// The checks that take `level`, `rules`, `exclude` and `waivers`.
    shared: BTreeSet<String>,
}

impl ParsedKeys {
    fn read() -> Result<BTreeSet<String>> {
        let mut keys = Self::default();
        keys.collect(&[])?;
        ensure!(!keys.shared.is_empty(), "no check uses the shared settings");
        let waiver = waiver_keys()?;
        let mut paths: BTreeSet<String> = keys
            .paths
            .iter()
            .map(|path| keys.shown(path, &waiver))
            .collect();
        if paths.remove(SUPPRESSION_KINDS) {
            paths.extend(
                SuppressionKind::ALL
                    .iter()
                    .map(|kind| SUPPRESSION_KINDS.replace(PLACEHOLDER, kind.key())),
            );
        }
        Ok(paths)
    }

    /// `protocols.level` as `<>.level`, because the page explains the shared settings once.
    fn shown(&self, path: &str, waiver: &BTreeSet<String>) -> String {
        let Some((check, setting)) = path.split_once('.') else {
            return path.to_owned();
        };
        let shared = match setting.strip_prefix("waivers[].") {
            Some(key) => waiver.contains(key),
            None => setting
                .split(['.', '['])
                .next()
                .is_some_and(|key| SHARED_KEYS.contains(&key)),
        };
        if self.shared.contains(check) && shared {
            format!("{PLACEHOLDER}.{setting}")
        } else {
            path.to_owned()
        }
    }

    fn collect(&mut self, path: &[String]) -> Result<()> {
        let below = |segment: &str| [path, &[segment.to_owned()]].concat();
        let takes_text = rejection(path, Value::String(UNKNOWN.to_owned()))
            .is_none_or(|message| !message.contains("invalid type: string"));
        let (rejected, has_required) = table_rejection(path);
        if !takes_text && rejected.contains("invalid type: map, expected a sequence") {
            let (last, parents) = path.split_last().context("the file is a table")?;
            return self.collect(&[parents, &[format!("{last}{LIST}")]].concat());
        }
        if takes_text || rejected.contains("invalid type: map") {
            let key = path.join(".");
            self.paths
                .insert(key.strip_suffix(LIST).unwrap_or(&key).to_owned());
            return Ok(());
        }
        let mut known = known_keys(&rejected);
        if known.is_empty() {
            ensure!(
                rejected.is_empty() || rejected.contains("invalid type: integer"),
                "cannot tell the keys of {path:?} from: {rejected}"
            );
            return self.collect(&below(PLACEHOLDER));
        }
        if rejected.contains(KNOWN_KEYS) {
            self.shared.insert(path.join("."));
        }
        if has_required {
            known.extend(waiver_keys()?);
        }
        known.iter().try_for_each(|key| self.collect(&below(key)))
    }
}

/// The first column of every table whose header starts with `Key`.
fn page_keys(page: &str) -> Result<BTreeSet<String>> {
    let chosen_name = Regex::new("<[^>]+>")?;
    let mut in_table = false;
    let mut keys = BTreeSet::new();
    for line in page.lines() {
        let Some(first) = line
            .strip_prefix("| ")
            .and_then(|row| row.split(" |").next())
        else {
            in_table = false;
            continue;
        };
        if first == "Key" {
            in_table = true;
        } else if in_table && first.starts_with('`') {
            keys.insert(
                chosen_name
                    .replace_all(first.trim_matches('`'), PLACEHOLDER)
                    .into_owned(),
            );
        }
    }
    Ok(keys)
}

fn examples(page: &str) -> impl Iterator<Item = &str> {
    page.split("```toml\n")
        .skip(1)
        .filter_map(|rest| rest.split("```").next())
}

/// The template's file with its commented settings turned on. A setting is commented as `#key`, and
/// prose as `# Text`.
fn uncommented(template: &str) -> Result<String> {
    let expression = Regex::new(r"\{\{[^}]*\}\}")?;
    Ok(template
        .lines()
        .filter(|line| !line.starts_with("{%"))
        .map(|line| {
            let setting = line
                .strip_prefix('#')
                .filter(|rest| !rest.is_empty() && !rest.starts_with(' '));
            expression
                .replace_all(setting.unwrap_or(line), "0")
                .into_owned()
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

#[test]
fn the_page_names_every_key_that_the_cli_parses_and_no_other() -> Result<()> {
    let parsed = ParsedKeys::read()?;
    let named = page_keys(&repository_file(PAGE)?)?;
    let missing: Vec<_> = parsed.difference(&named).collect();
    let gone: Vec<_> = named.difference(&parsed).collect();
    assert!(
        missing.is_empty() && gone.is_empty(),
        "{PAGE} lacks the keys {missing:?} and names keys the CLI does not parse: {gone:?}"
    );
    Ok(())
}

#[test]
fn the_parsed_keys_reach_into_lists_maps_and_shared_settings() -> Result<()> {
    let parsed = ParsedKeys::read()?;
    for key in [
        "file_size.allowlist.<>",
        "observability.packs[].catalog",
        "docs.waivers[].kind",
        "protocols.lease-columns",
        "protocols.waivers[].function",
        "suppressions.max.nolint",
        "<>.exclude[].paths",
        "<>.rules.<>.reason",
        "<>.waivers[].reason",
    ] {
        assert!(parsed.contains(key), "{key} in {parsed:?}");
    }
    Ok(())
}

#[test]
fn the_page_names_every_level_and_kind_of_docs_finding() -> Result<()> {
    let page = repository_file(PAGE)?;
    for (path, quote) in [
        (["protocols", "level"].as_slice(), "\""),
        (["docs", "waivers[]", "kind"].as_slice(), ""),
    ] {
        let path: Vec<_> = path.iter().map(|&segment| segment.to_owned()).collect();
        let rejected = rejection(&path, Value::String(UNKNOWN.to_owned())).unwrap_or_default();
        let values = known_keys(&rejected);
        assert!(!values.is_empty(), "{rejected}");
        for value in values {
            assert!(
                page.contains(&format!("`{quote}{value}{quote}`")),
                "{value}"
            );
        }
    }
    Ok(())
}

#[test]
fn the_unknown_key_error_lists_every_shared_key() -> Result<()> {
    let keys = serialized_keys(&toml::from_str::<RawSettings>("")?)?;
    assert_eq!(
        keys,
        SHARED_KEYS.iter().map(|key| (*key).to_owned()).collect()
    );
    Ok(())
}

#[test]
fn every_section_of_the_file_has_an_example_that_parses() -> Result<()> {
    let mut shown = BTreeSet::new();
    for example in examples(&repository_file(PAGE)?) {
        let config: CheckConfig = toml::from_str(example).with_context(|| example.to_owned())?;
        let wrong: Vec<String> = config
            .protocols
            .findings(Vec::new())
            .iter()
            .map(ToString::to_string)
            .filter(|finding| !finding.contains("matches no finding"))
            .collect();
        assert_eq!(wrong, Vec::<String>::new(), "{example}");
        shown.extend(
            example
                .parse::<Table>()?
                .into_iter()
                .map(|(section, _)| section),
        );
    }
    let sections = known_keys(&table_rejection(&[]).0).into_iter().collect();
    assert_eq!(shown, sections);
    Ok(())
}

#[test]
fn the_commented_settings_of_the_template_parse() -> Result<()> {
    let template = uncommented(&repository_file(TEMPLATE)?)?;
    let config: CheckConfig = toml::from_str(&template).with_context(|| template.clone())?;
    assert_eq!(config.docs.waivers.len(), 1);
    assert!(config.protocols.summary().is_some());
    Ok(())
}
