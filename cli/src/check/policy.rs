use std::{
    env,
    path::{Path, PathBuf},
};

use anyhow::Result;

use super::{CheckContext, Finding, Rule};
use crate::policy::{
    Finding as PolicyFinding, NO_DEPLOYMENT, OVERLAYS, PolicyCheckRequest, ProcessTools, VALUES,
    has_deployment, run_policy_check,
};

const NAME: &str = "policy";
const VALUES_PROFILE: &str = "values";

/// Runs `baukit policy check` over the product's chart renders and overlays. The baukit checkout is
/// `$BAUKIT_ROOT`, or else the one this binary was built from.
pub struct Policy;

impl Rule for Policy {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        if !has_deployment(context.root)? {
            return Ok(vec![Finding::note(
                NAME,
                "deploy",
                format!("the product has {NO_DEPLOYMENT}, so no policy runs"),
            )]);
        }
        let request = PolicyCheckRequest {
            root: context.root.to_path_buf(),
            baukit_root: Some(baukit_root()),
            resources: None,
        };
        let report = run_policy_check(&request, &ProcessTools)?;
        let notes = report.notes.iter().map(|note| {
            let path = if note.starts_with(OVERLAYS) {
                OVERLAYS
            } else {
                VALUES
            };
            Finding::note(NAME, path, note.as_str())
        });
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
        .map(|finding| {
            let path = if finding.profile == VALUES_PROFILE {
                VALUES
            } else {
                OVERLAYS
            };
            Finding::error(NAME, path, finding.to_string())
        })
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
    fn a_product_without_a_deployment_gets_a_note() -> Result<()> {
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
