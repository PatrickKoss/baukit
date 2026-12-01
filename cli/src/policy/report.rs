use std::{collections::BTreeMap, fmt};

use anyhow::{Result, bail};
use serde_json::Value;

use super::tools::ToolOutput;

const ENFORCING_ACTIONS: [&str; 2] = ["Deny", "Enforce"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Admission rejects a violation.
    Deny,
    /// The cluster only reports a violation.
    Audit,
    /// A cross-resource check that runs only over a whole render, always enforced.
    Bundle,
}

impl Mode {
    pub fn of(policy: &Value) -> Self {
        let spec = policy.get("spec");
        let actions = spec
            .and_then(|spec| spec.get("validationActions"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .chain(
                spec.and_then(|spec| spec.get("validationFailureAction"))
                    .and_then(Value::as_str),
            );
        let mut enforcing = false;
        for action in actions {
            enforcing |= ENFORCING_ACTIONS.contains(&action);
        }
        if enforcing { Self::Deny } else { Self::Audit }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// A violation of a policy that admission or the bundle checks enforce.
    Fail,
    /// A violation the cluster would only report.
    Audit,
    /// The policy could not evaluate.
    Error,
}

impl Outcome {
    #[must_use]
    pub const fn fails(self) -> bool {
        !matches!(self, Self::Audit)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub profile: String,
    pub policy: String,
    pub resource: String,
    pub message: String,
    pub outcome: Outcome,
}

impl fmt::Display for Finding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self.outcome {
            Outcome::Fail => "FAIL",
            Outcome::Audit => "AUDIT",
            Outcome::Error => "ERROR",
        };
        write!(
            formatter,
            "{label} {}: {}: {}: {}",
            self.profile, self.policy, self.resource, self.message
        )
    }
}

/// The JSON policy report in the output. Generating policies print YAML before it.
fn policy_report(output: &ToolOutput) -> Result<Value> {
    let text = output.stdout.as_str();
    for (start, _) in text.match_indices('{') {
        let Some(rest) = text.get(start..) else {
            continue;
        };
        let parsed = serde_json::Deserializer::from_str(rest)
            .into_iter::<Value>()
            .next();
        if let Some(Ok(report)) = parsed
            && report.get("summary").is_some()
        {
            return Ok(report);
        }
    }
    bail!(
        "kyverno apply printed no policy report:\n{}\n{}",
        output.stdout.trim(),
        output.stderr.trim()
    )
}

pub fn findings(
    profile: &str,
    output: &ToolOutput,
    modes: &BTreeMap<String, Mode>,
) -> Result<Vec<Finding>> {
    let report = policy_report(output)?;
    let results = report
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut findings = Vec::new();
    for result in &results {
        let field = |key: &str| result.get(key).and_then(Value::as_str).unwrap_or_default();
        let policy = field("policy");
        let outcome = match field("result") {
            "fail" if modes.get(policy) == Some(&Mode::Audit) => Outcome::Audit,
            "fail" => Outcome::Fail,
            "error" => Outcome::Error,
            _ => continue,
        };
        let resources = result
            .get("resources")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for resource in &resources {
            let part = |key: &str| {
                resource
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
            };
            findings.push(Finding {
                profile: profile.to_owned(),
                policy: policy.to_owned(),
                resource: format!("{}/{}/{}", part("kind"), part("namespace"), part("name")),
                message: field("message").trim().to_owned(),
                outcome,
            });
        }
    }
    if !output.success && findings.is_empty() {
        bail!(
            "kyverno apply failed without a finding:\n{}",
            output.stderr.trim()
        );
    }
    Ok(findings)
}

pub fn passed(output: &ToolOutput) -> Result<u64> {
    let report = policy_report(output)?;
    Ok(report
        .pointer("/summary/pass")
        .and_then(Value::as_u64)
        .unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(stdout: &str, success: bool) -> ToolOutput {
        ToolOutput {
            success,
            stdout: stdout.to_owned(),
            stderr: String::new(),
        }
    }

    const REPORT: &str = r#"generated: {"kind": "NetworkPolicy"}
{"summary": {"pass": 3, "fail": 2}, "results": [
 {"policy": "deny-me", "result": "fail", "message": "bad", "resources": [{"kind": "Deployment", "namespace": "product", "name": "api"}]},
 {"policy": "audit-me", "result": "fail", "message": "meh", "resources": [{"kind": "Pod", "namespace": "product", "name": "p"}]},
 {"policy": "deny-me", "result": "pass", "resources": [{"kind": "Deployment", "namespace": "product", "name": "web"}]}
]}"#;

    #[test]
    fn classifies_fails_by_the_policy_mode() -> Result<()> {
        let modes = BTreeMap::from([
            ("deny-me".to_owned(), Mode::Deny),
            ("audit-me".to_owned(), Mode::Audit),
        ]);
        let findings = findings("values", &output(REPORT, false), &modes)?;
        let outcomes: Vec<_> = findings
            .iter()
            .map(|finding| (finding.policy.as_str(), finding.outcome))
            .collect();
        assert_eq!(
            outcomes,
            [("deny-me", Outcome::Fail), ("audit-me", Outcome::Audit)]
        );
        assert_eq!(
            findings.first().map(ToString::to_string).as_deref(),
            Some("FAIL values: deny-me: Deployment/product/api: bad")
        );
        assert_eq!(passed(&output(REPORT, false))?, 3);
        Ok(())
    }

    #[test]
    fn a_failed_run_without_a_report_is_an_error() {
        assert!(
            findings(
                "values",
                &output("Error: no matches for kind", false),
                &BTreeMap::new()
            )
            .is_err()
        );
    }

    #[test]
    fn a_run_with_only_audit_fails_is_not_an_error() -> Result<()> {
        let report = r#"{"summary": {"pass": 0, "fail": 1}, "results": [{"policy": "audit-me", "result": "fail", "message": "meh", "resources": [{"kind": "Deployment", "namespace": "product", "name": "api"}]}]}"#;
        let modes = BTreeMap::from([("audit-me".to_owned(), Mode::Audit)]);
        let findings = findings("values", &output(report, false), &modes)?;
        assert!(findings.iter().all(|finding| !finding.outcome.fails()));
        assert_eq!(findings.len(), 1);
        Ok(())
    }

    #[test]
    fn mode_reads_validation_actions() -> Result<()> {
        let deny: Value = serde_json::from_str(r#"{"spec": {"validationActions": ["Deny"]}}"#)?;
        let audit: Value = serde_json::from_str(r#"{"spec": {"validationActions": ["Audit"]}}"#)?;
        assert_eq!(Mode::of(&deny), Mode::Deny);
        assert_eq!(Mode::of(&audit), Mode::Audit);
        assert_eq!(Mode::of(&Value::Null), Mode::Audit);
        Ok(())
    }
}
