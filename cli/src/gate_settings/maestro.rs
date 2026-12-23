use crate::{Capabilities, QualityManifest};

const FLOWS: &str = "mobile/.maestro/**";

/// The steps that read a Maestro flow. The generated screen and back flows keep every mobile step,
/// because the type check and the unit tests read them.
pub(super) fn add_flows(mut add: impl FnMut(&str, &[&str])) {
    add(FLOWS, &["android-build", "android-e2e", "maestro-lint"]);
    add("mobile/.maestro/navigation-back*", &["mobile"]);
    add("mobile/.maestro/screens*", &["mobile"]);
}

pub(super) fn render_replaces(capabilities: &Capabilities) -> String {
    if capabilities.components.mobile() {
        format!("affected_replaces = [\"{FLOWS}\"]\n")
    } else {
        String::new()
    }
}

/// Each `quality.affected_replaces` glob has to have its steps in `[quality.affected]`.
pub(super) fn validate_replaces(quality: &QualityManifest, failures: &mut Vec<String>) {
    for glob in &quality.affected_replaces {
        if !quality.affected.contains_key(glob) {
            failures.push(format!(
                "quality.affected_replaces names `{glob}`, which quality.affected lacks"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{default_affected, render_quality_extras, tests::capabilities, validate};
    use crate::QualityManifest;

    #[test]
    fn a_flow_replaces_the_mobile_glob_and_the_generated_flows_keep_it() {
        let caps = capabilities(false, false, true);
        let affected = default_affected(&caps);
        assert_eq!(
            affected["mobile/.maestro/**"],
            ["android-build", "android-e2e", "maestro-lint"]
        );
        assert_eq!(affected["mobile/.maestro/screens*"], ["mobile"]);
        assert_eq!(affected["mobile/.maestro/navigation-back*"], ["mobile"]);
        let replaces = "affected_replaces = [\"mobile/.maestro/**\"]\n";
        assert!(render_quality_extras("demo", &caps, true).contains(replaces));
        let web = capabilities(false, true, false);
        assert!(!render_quality_extras("demo", &web, true).contains("affected_replaces"));
    }

    #[test]
    fn a_replacing_glob_without_steps_and_a_wrong_image_input_are_reported() {
        let quality: QualityManifest = toml::from_str(
            "affected_replaces = [\"web/src/**\", \"web/flows/**\"]\n[affected]\n\"web/src/**\" = [\"web\"]\n[cache]\nimage_inputs = [\"../x\"]\n",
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
                "quality.affected_replaces names `web/flows/**`, which quality.affected lacks",
                "quality.cache.image_inputs glob `../x` must be a relative path without `..`",
            ]
        );
    }
}
