use serde::{Deserialize, Serialize};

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
    fn unknown_admission_keys_are_rejected() {
        let parsed = toml::from_str::<QualityManifest>("[admission]\nmax_load = 2\n");
        let error = parsed.expect_err("unknown key fails").to_string();
        assert!(error.contains("unknown field `max_load`"), "{error}");
    }
}
