use std::{
    env,
    path::{Path, PathBuf},
};

use anyhow::Result;

use super::{CheckContext, Finding, Rule};
use crate::policy::{Finding as PolicyFinding, PolicyCheckRequest, ProcessTools, run_policy_check};

const NAME: &str = "policy";
const VALUES: &str = "deploy/values.yaml";

/// Runs `baukit policy check` over the product's chart renders. The baukit checkout is
/// `$BAUKIT_ROOT`, or else the one this binary was built from.
pub struct Policy;

impl Rule for Policy {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        if !context.root.join(VALUES).is_file() {
            return Ok(vec![Finding::note(
                NAME,
                VALUES,
                "missing; the product deploys no baukit-app chart, so no policy runs",
            )]);
        }
        let request = PolicyCheckRequest {
            root: context.root.to_path_buf(),
            baukit_root: Some(baukit_root()),
            resources: None,
        };
        let report = run_policy_check(&request, &ProcessTools)?;
        let notes = report
            .notes
            .iter()
            .map(|note| Finding::note(NAME, VALUES, note.as_str()));
        Ok(notes.chain(findings(&report.findings)).collect())
    }
}

fn baukit_root() -> PathBuf {
    env::var_os("BAUKIT_ROOT").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join(".."),
        PathBuf::from,
    )
}

fn findings(found: &[PolicyFinding]) -> Vec<Finding> {
    found
        .iter()
        .filter(|finding| finding.outcome.fails())
        .map(|finding| Finding::error(NAME, VALUES, finding.to_string()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::Outcome;

    fn finding(outcome: Outcome) -> PolicyFinding {
        PolicyFinding {
            profile: "values".to_owned(),
            policy: "bundle-workload-netpol".to_owned(),
            resource: "Deployment/product/api".to_owned(),
            message: "no allow policy".to_owned(),
            outcome,
        }
    }

    #[test]
    fn fail_and_error_outcomes_become_errors_and_audits_do_not() {
        let found = findings(&[
            finding(Outcome::Audit),
            finding(Outcome::Fail),
            finding(Outcome::Error),
        ]);
        assert_eq!(found.len(), 2);
        assert_eq!(
            found[0].to_string(),
            "policy: deploy/values.yaml: FAIL values: bundle-workload-netpol: Deployment/product/api: no allow policy"
        );
        assert!(found[1].message.starts_with("ERROR values:"));
    }

    #[test]
    fn a_product_without_values_gets_a_note() -> Result<()> {
        let root = tempfile::tempdir()?;
        let config = super::super::CheckConfig::default();
        let context = CheckContext {
            root: root.path(),
            config: &config,
            options: super::super::CheckOptions::default(),
        };
        let found = Policy.run(&context)?;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].severity, super::super::Severity::Note);
        Ok(())
    }
}
