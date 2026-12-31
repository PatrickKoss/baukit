use crate::{AuthProvider, Capabilities};

pub(super) const STEP: &str = "keycloak-browser";
const INPUTS: [&str; 3] = [
    "keycloak/themes/**",
    "scripts/keycloak-theme*",
    "scripts/test-keycloak-theme-patches.sh",
];

pub(super) fn has_step(capabilities: &Capabilities) -> bool {
    capabilities.components.backend() && capabilities.auth == Some(AuthProvider::Oidc)
}

/// The realm and `compose.yaml` stay out: the backend tests read them too, so they force a full
/// gate, which brings in the step.
pub(super) fn add_inputs(capabilities: &Capabilities, mut add: impl FnMut(&str, &[&str])) {
    if has_step(capabilities) {
        for glob in INPUTS {
            add(glob, &[STEP]);
        }
    }
}

pub(super) fn render_tiers(capabilities: &Capabilities) -> String {
    if has_step(capabilities) {
        format!("\n[quality.tiers]\nrelease_only = [\"{STEP}\"]\n")
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::super::{render_quality_extras, template_steps, tests::capabilities, validate};
    use super::*;
    use crate::QualityManifest;

    #[derive(Deserialize)]
    struct Rendered {
        quality: QualityManifest,
    }

    #[test]
    fn only_a_backend_with_oidc_sign_in_gets_the_step_and_its_settings() {
        let template = include_str!("../../../templates/common/__strict__/scripts/quality-gate.sh");
        for (backend, auth, expected) in [
            (true, Some(AuthProvider::Oidc), true),
            (true, Some(AuthProvider::Clerk), false),
            (true, Some(AuthProvider::Workos), false),
            (true, None, false),
            (false, Some(AuthProvider::Oidc), false),
        ] {
            let mut caps = capabilities(backend, true, false);
            caps.auth = auth;
            let steps = template_steps(template, &caps).expect("renders");
            assert_eq!(steps.contains(STEP), expected, "{backend} {auth:?}");

            let settings = render_quality_extras("demo", &caps, true);
            assert_eq!(settings.contains(STEP), expected, "{backend} {auth:?}");
            let text = format!("[quality]\nprofile = \"strict\"\n{settings}");
            let Rendered { quality } = toml::from_str(&text).expect("quality parses");
            let mut failures = Vec::new();
            validate(&quality, &caps, None, &mut failures);
            assert!(failures.is_empty(), "{failures:?}");
        }
    }
}
