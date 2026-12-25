use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// `AdmissionLimits.max_load_per_core` in `scripts/gate_admission.py`.
const DEFAULT_MAX_LOAD_PER_CORE: f64 = 1.5;

/// Settings `scripts/gate_admission.py` takes from `[quality.admission]`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AdmissionSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_load_per_core: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runnable_per_core: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_mem_available_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_psi_some_avg10: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settle_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jitter_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_wait_seconds: Option<f64>,
    /// Steps that start at a lower load per core than the others.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub quiet_steps: BTreeMap<String, f64>,
}

impl AdmissionSettings {
    fn numbers(&self) -> [(&'static str, Option<f64>); 9] {
        [
            ("max_load_per_core", self.max_load_per_core),
            ("max_runnable_per_core", self.max_runnable_per_core),
            ("min_mem_available_percent", self.min_mem_available_percent),
            ("max_psi_some_avg10", self.max_psi_some_avg10),
            ("band", self.band),
            ("settle_seconds", self.settle_seconds),
            ("jitter_seconds", self.jitter_seconds),
            ("poll_seconds", self.poll_seconds),
            ("max_wait_seconds", self.max_wait_seconds),
        ]
    }
}

pub(super) fn validate_admission(admission: &AdmissionSettings, failures: &mut Vec<String>) {
    for (key, value) in admission.numbers() {
        if value.is_some_and(|number| !number.is_finite() || number < 0.0) {
            failures.push(format!(
                "quality.admission.{key} must be a number of at least 0"
            ));
        }
    }
    if admission.band.is_some_and(|band| band >= 1.0) {
        failures.push("quality.admission.band must be below 1".to_owned());
    }
    if admission.poll_seconds.is_some_and(|poll| poll <= 0.0) {
        failures.push("quality.admission.poll_seconds must be above 0".to_owned());
    }
}

pub(super) fn validate_quiet_steps(
    quality: &crate::QualityManifest,
    steps: &BTreeSet<String>,
    failures: &mut Vec<String>,
) {
    let general = quality
        .admission
        .max_load_per_core
        .unwrap_or(DEFAULT_MAX_LOAD_PER_CORE);
    for (name, load) in &quality.admission.quiet_steps {
        if !steps.contains(name) {
            failures.push(format!(
                "quality.admission.quiet_steps names unknown step `{name}`"
            ));
        } else if quality.light.contains(name) {
            failures.push(format!(
                "quality.admission.quiet_steps `{name}` is a light step, which skips admission"
            ));
        } else if !(*load > 0.0 && *load < general) {
            failures.push(format!(
                "quality.admission.quiet_steps `{name}` must be above 0 and below {general}"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{tests::capabilities, validate};
    use crate::QualityManifest;

    #[test]
    fn admission_keys_are_checked() {
        let quality: QualityManifest = toml::from_str(
            "[admission]\nmax_load_per_core = 1.5\nband = 1.0\npoll_seconds = 0\nsettle_seconds = -1\n",
        )
        .expect("quality parses");
        let mut failures = Vec::new();
        validate(
            &quality,
            &capabilities(false, true, false),
            None,
            &mut failures,
        );
        assert_eq!(
            failures,
            [
                "quality.admission.settle_seconds must be a number of at least 0",
                "quality.admission.band must be below 1",
                "quality.admission.poll_seconds must be above 0",
            ]
        );
    }

    #[test]
    fn quiet_steps_name_heavy_steps_with_a_lower_load() {
        let failures = |text: &str| {
            let quality: QualityManifest = toml::from_str(text).expect("quality parses");
            let mut failures = Vec::new();
            validate(
                &quality,
                &capabilities(true, true, false),
                None,
                &mut failures,
            );
            failures
        };
        assert_eq!(
            failures(
                "light = [\"backend\"]\n[admission.quiet_steps]\nbackend = 0.5\nnope = 0.5\nweb = 1.5\n"
            ),
            [
                "quality.admission.quiet_steps `backend` is a light step, which skips admission",
                "quality.admission.quiet_steps names unknown step `nope`",
                "quality.admission.quiet_steps `web` must be above 0 and below 1.5",
            ]
        );
        assert!(failures("[admission.quiet_steps]\nweb = 0.5\n").is_empty());
    }

    #[test]
    fn unknown_admission_keys_are_rejected() {
        let parsed = toml::from_str::<QualityManifest>("[admission]\nmax_load = 2\n");
        let error = parsed.expect_err("unknown key fails").to_string();
        assert!(error.contains("unknown field `max_load`"), "{error}");
    }
}
