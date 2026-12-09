use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// Work a gate step runs outside its own workers, from `[quality.step_costs.<step>]`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StepCost {
    #[serde(default)]
    pub cores: u16,
    #[serde(default)]
    pub memory_gb: u16,
}

pub(super) fn validate_step_costs(
    quality: &crate::QualityManifest,
    steps: &BTreeSet<String>,
    failures: &mut Vec<String>,
) {
    for name in quality.step_costs.keys() {
        if !steps.contains(name) {
            failures.push(format!("quality.step_costs names unknown step `{name}`"));
        } else if quality.light.contains(name) {
            failures.push(format!(
                "quality.step_costs `{name}` is a light step, which draws no cores"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{tests::capabilities, validate};
    use crate::QualityManifest;

    fn failures(text: &str) -> Vec<String> {
        let quality: QualityManifest = toml::from_str(text).expect("quality parses");
        let mut failures = Vec::new();
        validate(
            &quality,
            &capabilities(true, true, false),
            None,
            &mut failures,
        );
        failures
    }

    #[test]
    fn step_costs_name_known_heavy_steps() {
        assert_eq!(
            failures(
                "light = [\"backend\"]\n[step_costs.backend]\ncores = 2\n[step_costs.nope]\nmemory_gb = 4\n"
            ),
            [
                "quality.step_costs `backend` is a light step, which draws no cores",
                "quality.step_costs names unknown step `nope`",
            ]
        );
        assert!(
            failures("jobserver = true\n[step_costs.web]\ncores = 6\nmemory_gb = 8\n").is_empty()
        );
    }

    #[test]
    fn step_cost_values_are_typed() {
        for text in [
            "[step_costs.web]\ncores = -1\n",
            "[step_costs.web]\ndisk = 1\n",
            "jobserver = \"yes\"\n",
        ] {
            assert!(toml::from_str::<QualityManifest>(text).is_err(), "{text}");
        }
    }
}
