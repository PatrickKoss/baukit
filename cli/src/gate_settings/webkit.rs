use std::path::{Component, Path};

use crate::Manifest;

/// Checks that `quality.webkit_config` names a Playwright config the web app has.
pub fn validate_config(root: &Path, manifest: &Manifest, failures: &mut Vec<String>) {
    let Some(config) = &manifest.quality.webkit_config else {
        return;
    };
    let path = Path::new(config);
    let relative = path
        .components()
        .all(|component| matches!(component, Component::Normal(_)));
    if !manifest.capabilities.components.web() {
        failures.push("quality.webkit_config requires the web capability".to_owned());
    } else if !relative || !config.starts_with("e2e/") || !config.ends_with(".config.ts") {
        failures.push(format!(
            "quality.webkit_config `{config}` must be an e2e/*.config.ts file"
        ));
    } else if !root.join("web").join(path).is_file() {
        failures.push(format!(
            "quality.webkit_config `web/{config}` does not exist"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::super::{tests::capabilities, validate};
    use crate::QualityManifest;

    #[test]
    fn shell_lint_exclude_takes_relative_globs() {
        let quality: QualityManifest = toml::from_str(
            "shell_lint_exclude = [\"backend/**/tests/fixtures/**\", \"/abs/**\", \"../x\"]\n",
        )
        .expect("quality parses");
        let mut failures = Vec::new();
        validate(
            &quality,
            &capabilities(false, false, false),
            None,
            &mut failures,
        );
        assert_eq!(
            failures,
            ["/abs/**", "../x"].map(|glob| format!(
                "quality.shell_lint_exclude glob `{glob}` must be a relative path without `..`"
            ))
        );
    }

    #[test]
    fn extension_keys_reject_other_types() {
        for text in [
            "shell_lint_exclude = \"fixtures/**\"\n",
            "webkit_config = [\"e2e/playwright.stack.config.ts\"]\n",
        ] {
            assert!(toml::from_str::<QualityManifest>(text).is_err(), "{text}");
        }
    }
}
