mod domain;

use anyhow::Result;

use super::{
    CheckContext, Finding, Rule, observability::unlisted_metrics, patterns::ast_grep_findings,
};

const NAME: &str = "operability";
/// The operability ast-grep rules (OB-L1 to OB-L8, OB-L12) in `lint/ast-grep/rules/ob-*.yml`.
const OPERABILITY_RULE_IDS: &str = "^ob-";

pub struct Operability;

impl Rule for Operability {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let mut findings = ast_grep_findings(context, NAME, OPERABILITY_RULE_IDS)?;
        findings.extend(domain_tracing_findings(context)?);
        if let Some(config) = &context.config.observability {
            findings.extend(
                unlisted_metrics(context.root, config)?
                    .into_iter()
                    .map(|metric| {
                        Finding::error(
                            NAME,
                            metric.path,
                            format!(
                                "ob-metric-allowlist: product metric `{}` is missing from the [observability] metrics list",
                                metric.name
                            ),
                        )
                        .at_line(metric.line)
                    }),
            );
        }
        Ok(findings)
    }
}

fn domain_tracing_findings(context: &CheckContext<'_>) -> Result<Vec<Finding>> {
    Ok(domain::domain_tracing(context.root)?
        .into_iter()
        .map(|found| {
            Finding::error(
                NAME,
                found.path,
                format!(
                    "ob-domain-tracing: the domain crate depends on `{}`; return errors and let the HTTP or job boundary log them once",
                    found.dependency
                ),
            )
            .at_line(found.line)
        })
        .collect())
}
