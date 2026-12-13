use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const DEFAULT_CI_TIMEOUT_MINUTES: u16 = 90;
const MAX_CI_TIMEOUT_MINUTES: u16 = 360;
const PLAYWRIGHT_BROWSERS: &str = "PLAYWRIGHT_BROWSERS_PATH";

/// Settings the generated `ci.yml` quality job takes from `[quality.ci]`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CiSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_minutes: Option<u16>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

fn valid_env_name(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_uppercase() || first == '_')
        && characters.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

pub(super) fn validate(ci: &CiSettings, failures: &mut Vec<String>) {
    if let Some(minutes) = ci.timeout_minutes
        && !(1..=MAX_CI_TIMEOUT_MINUTES).contains(&minutes)
    {
        failures.push(format!(
            "quality.ci.timeout_minutes must be from 1 to {MAX_CI_TIMEOUT_MINUTES}"
        ));
    }
    for name in ci.env.keys().filter(|name| !valid_env_name(name)) {
        failures.push(format!(
            "quality.ci.env key `{name}` must be upper case letters, digits and underscores"
        ));
    }
    if let Some(path) = ci.env.get(PLAYWRIGHT_BROWSERS)
        && !["/", "${{"].iter().any(|start| path.starts_with(start))
    {
        failures.push(format!(
            "quality.ci.env.{PLAYWRIGHT_BROWSERS} must be an absolute path or start with a GitHub expression, because the browser install runs in web/ and the gate in the repository root"
        ));
    }
}
