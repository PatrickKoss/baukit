use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::Capabilities;

/// Settings `scripts/gate_results.py` takes from `[quality.cache]`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CacheSettings {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub never: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scoped: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probes: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub step_probes: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub opt_in_probes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_inputs: Option<Vec<String>>,
}

/// Steps that read data a commit does not change, so a cached pass would go stale.
fn never_cached(capabilities: &Capabilities) -> Vec<&'static str> {
    let mut steps = vec!["secret-scan", "osv"];
    if capabilities.components.backend() {
        steps.extend(["cargo-deny", "migrations"]);
    }
    if capabilities.components.web() || capabilities.components.mobile() {
        steps.push("ts-duplicates");
    }
    steps
}

pub(super) fn render_cache(capabilities: &Capabilities) -> String {
    let never = never_cached(capabilities)
        .iter()
        .map(|step| format!("\"{step}\""))
        .collect::<Vec<_>>()
        .join(", ");
    format!("[quality.cache]\nnever = [{never}]\n")
}

pub(super) fn validate_cache(
    cache: &CacheSettings,
    steps: &BTreeSet<String>,
    failures: &mut Vec<String>,
) {
    let listed = [("never", &cache.never), ("scoped", &cache.scoped)];
    for (key, names) in listed {
        for name in names {
            if !steps.contains(name) {
                failures.push(format!("quality.cache.{key} names unknown step `{name}`"));
            }
        }
    }
    validate_probes(cache, steps, failures);
}

fn validate_probes(cache: &CacheSettings, steps: &BTreeSet<String>, failures: &mut Vec<String>) {
    if let Some(probes) = &cache.probes {
        for (name, command) in probes {
            if command.trim().is_empty() {
                failures.push(format!("quality.cache.probes.{name} is an empty command"));
            }
        }
    }
    for (step, names) in &cache.step_probes {
        if !steps.contains(step) {
            failures.push(format!(
                "quality.cache.step_probes names unknown step `{step}`"
            ));
        }
        for name in names {
            if !probe_known(cache, name) {
                failures.push(format!(
                    "quality.cache.step_probes.{step} names unknown probe `{name}`"
                ));
            }
        }
    }
    for name in &cache.opt_in_probes {
        if !probe_known(cache, name) {
            failures.push(format!(
                "quality.cache.opt_in_probes names unknown probe `{name}`"
            ));
        }
    }
}

fn probe_known(cache: &CacheSettings, name: &str) -> bool {
    cache
        .probes
        .as_ref()
        .map_or(DEFAULT_PROBES.contains(&name), |probes| {
            probes.contains_key(name)
        })
}

/// Probe names `scripts/gate_results.py` runs when `[quality.cache.probes]` is absent.
const DEFAULT_PROBES: [&str; 8] = [
    "android-sdk",
    "cargo",
    "corepack",
    "docker",
    "node",
    "python",
    "rustc",
    "rustc-nightly",
];

#[cfg(test)]
mod tests {
    use super::super::{tests::capabilities, validate};
    use crate::QualityManifest;

    #[test]
    fn cache_probe_and_scope_names_must_be_known() {
        let caps = capabilities(false, true, false);
        let quality: QualityManifest = toml::from_str(
            "[cache]\nscoped = [\"nope\"]\n[cache.step_probes]\nosv = [\"rustc\", \"gcc\"]\nother = []\n",
        )
        .expect("quality parses");
        let mut failures = Vec::new();
        validate(&quality, &caps, None, &mut failures);
        assert_eq!(
            failures,
            [
                "quality.cache.scoped names unknown step `nope`",
                "quality.cache.step_probes.osv names unknown probe `gcc`",
                "quality.cache.step_probes names unknown step `other`",
            ]
        );
    }

    #[test]
    fn configured_probes_replace_the_defaults() {
        let caps = capabilities(false, true, false);
        let quality: QualityManifest = toml::from_str(
            "[cache.probes]\nnode = \"node --version\"\nblank = \" \"\n[cache.step_probes]\nosv = [\"rustc\"]\n",
        )
        .expect("quality parses");
        let mut failures = Vec::new();
        validate(&quality, &caps, None, &mut failures);
        assert_eq!(
            failures,
            [
                "quality.cache.probes.blank is an empty command",
                "quality.cache.step_probes.osv names unknown probe `rustc`",
            ]
        );
    }

    #[test]
    fn opt_in_probes_must_be_defined_probes() {
        let caps = capabilities(false, true, false);
        let quality: QualityManifest = toml::from_str(
            "[cache]\nopt_in_probes = [\"release\", \"tag\"]\n[cache.probes]\nrelease = \"git describe\"\n",
        )
        .expect("quality parses");
        let mut failures = Vec::new();
        validate(&quality, &caps, None, &mut failures);
        assert_eq!(
            failures,
            ["quality.cache.opt_in_probes names unknown probe `tag`"]
        );
    }

    #[test]
    fn cache_never_names_must_be_gate_steps() {
        let caps = capabilities(false, true, false);
        let quality: QualityManifest =
            toml::from_str("[cache]\nnever = [\"osv\", \"cargo-deny\", \"nope\"]\n")
                .expect("quality parses");
        let mut failures = Vec::new();
        validate(&quality, &caps, None, &mut failures);
        assert_eq!(
            failures,
            [
                "quality.cache.never names unknown step `cargo-deny`",
                "quality.cache.never names unknown step `nope`",
            ]
        );
    }
}
