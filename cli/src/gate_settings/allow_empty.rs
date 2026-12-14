use std::collections::BTreeSet;

use crate::Capabilities;

const EVERY_PRODUCT: [(&str, &str); 3] = [
    ("metric-names", "no product metrics yet"),
    ("models", "no model under models/ yet"),
    (
        "models-inductive",
        "no model with an inductive invariant yet",
    ),
];
const BACKEND: (&str, &str) = ("rust-doctests", "no doc example yet");
const MOBILE: (&str, &str) = ("native-lint", "no Kotlin source yet");

/// The steps that have nothing to check in a new product.
pub(super) fn render_allow_empty(capabilities: &Capabilities) -> String {
    let entries = EVERY_PRODUCT
        .into_iter()
        .chain(capabilities.components.backend().then_some(BACKEND))
        .chain(capabilities.components.mobile().then_some(MOBILE));
    let lines: String = entries
        .map(|(step, reason)| format!("{step} = \"{reason}\"\n"))
        .collect();
    format!("[quality.allow_empty]\n{lines}\n")
}

/// `[quality.allow_empty]` names gate steps, each with the reason why it may check nothing.
pub(super) fn validate_allow_empty(
    quality: &crate::QualityManifest,
    steps: &BTreeSet<String>,
    failures: &mut Vec<String>,
) {
    for (name, reason) in &quality.allow_empty {
        if !steps.contains(name) {
            failures.push(format!("quality.allow_empty names unknown step `{name}`"));
        }
        if reason.trim().is_empty() {
            failures.push(format!("quality.allow_empty.{name} gives no reason"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{parse_gate_steps, tests::capabilities, validate};
    use crate::QualityManifest;

    #[test]
    fn allow_empty_takes_gate_steps_with_a_reason() {
        let gate = parse_gate_steps(
            "models fast - always -\nimages images - selected -\nlint fast - always -\n",
        )
        .expect("listing parses");
        let quality: QualityManifest = toml::from_str(
            "[allow_empty]\nimages = \" \"\nmodels = \"no model yet\"\nnope = \"gone\"\n",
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
                "quality.allow_empty.images gives no reason",
                "quality.allow_empty names unknown step `nope`",
            ]
        );
    }
}
