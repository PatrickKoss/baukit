use serde::{Deserialize, Serialize};

use crate::{Capabilities, QualityManifest};

/// The program that plays the Android device of the QA targets. Without a value the scripts use
/// the default of `mobile/scripts/qa/android.sh`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AndroidEngine {
    Google,
    Apksim,
}

pub(super) fn validate(
    quality: &QualityManifest,
    capabilities: &Capabilities,
    failures: &mut Vec<String>,
) {
    if quality.android_engine.is_some() && !capabilities.components.mobile() {
        failures.push("quality.android_engine requires the mobile capability".to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::super::{tests::capabilities, validate};
    use crate::QualityManifest;

    fn failures(text: &str, mobile: bool) -> Vec<String> {
        let quality: QualityManifest = toml::from_str(text).expect("quality parses");
        let mut failures = Vec::new();
        validate(
            &quality,
            &capabilities(!mobile, false, mobile),
            None,
            &mut failures,
        );
        failures
    }

    #[test]
    fn the_engine_requires_the_mobile_capability() {
        for engine in ["google", "apksim"] {
            let text = format!("android_engine = \"{engine}\"\n");
            assert_eq!(failures(&text, true), [""; 0]);
            assert_eq!(
                failures(&text, false),
                ["quality.android_engine requires the mobile capability"]
            );
        }
        assert_eq!(failures("", false), [""; 0]);
    }

    #[test]
    fn an_unknown_engine_does_not_parse() {
        let error = toml::from_str::<QualityManifest>("android_engine = \"gogle\"\n")
            .expect_err("the engine is unknown")
            .to_string();
        assert!(
            error.contains("expected `google` or `apksim`"),
            "names the known engines: {error}"
        );
    }

    #[test]
    fn a_manifest_without_the_setting_stays_without_it() {
        let quality: QualityManifest = toml::from_str("").expect("quality parses");
        let text = toml::to_string(&quality).expect("quality renders");
        assert!(!text.contains("android_engine"), "{text}");
    }
}
