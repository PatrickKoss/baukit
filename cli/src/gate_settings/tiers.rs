use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// Gate tiers from `[quality.tiers]`: steps the default full gate runs only when a changed path
/// selects them, while `--tier release` always runs them.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TierSettings {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub release_only: Vec<String>,
    /// Steps of `release_only` that no changed path brings into another run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub release_run_only: Vec<String>,
}

pub(super) fn validate_tiers(
    quality: &crate::QualityManifest,
    steps: &BTreeSet<String>,
    failures: &mut Vec<String>,
) {
    for name in quality
        .tiers
        .release_only
        .iter()
        .filter(|name| !steps.contains(*name))
    {
        failures.push(format!(
            "quality.tiers.release_only names unknown step `{name}`"
        ));
    }
    for name in quality
        .tiers
        .release_run_only
        .iter()
        .filter(|name| !quality.tiers.release_only.contains(name))
    {
        failures.push(format!(
            "quality.tiers.release_run_only names step `{name}`, which release_only does not list"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::super::{parse_gate_steps, tests::capabilities, validate};
    use crate::QualityManifest;

    #[test]
    fn release_only_names_must_be_gate_steps() {
        let gate = parse_gate_steps("fuzz fuzz - selected -\nlint fast - always -\n")
            .expect("listing parses");
        let quality: QualityManifest =
            toml::from_str("[tiers]\nrelease_only = [\"fuzz\", \"nope\"]\n")
                .expect("quality parses");
        let mut failures = Vec::new();
        validate(
            &quality,
            &capabilities(false, false, false),
            Some(&gate),
            &mut failures,
        );
        assert_eq!(
            failures,
            ["quality.tiers.release_only names unknown step `nope`"]
        );
    }

    #[test]
    fn release_run_only_names_must_be_release_only_steps() {
        let gate = parse_gate_steps("fuzz fuzz - selected -\nproofs proofs - selected -\n")
            .expect("listing parses");
        let quality: QualityManifest = toml::from_str(
            "[tiers]\nrelease_only = [\"fuzz\"]\nrelease_run_only = [\"fuzz\", \"proofs\"]\n",
        )
        .expect("quality parses");
        let mut failures = Vec::new();
        validate(
            &quality,
            &capabilities(false, false, false),
            Some(&gate),
            &mut failures,
        );
        assert_eq!(
            failures,
            [
                "quality.tiers.release_run_only names step `proofs`, which release_only does not list"
            ]
        );
    }

    #[test]
    fn tier_settings_are_typed_and_default_to_none() {
        assert!(toml::from_str::<QualityManifest>("[tiers]\nfull = []\n").is_err());
        assert!(toml::from_str::<QualityManifest>("[tiers]\nrelease_only = \"fuzz\"\n").is_err());
        let quality: QualityManifest = toml::from_str("").expect("quality parses");
        assert!(quality.tiers.release_only.is_empty());
    }
}
