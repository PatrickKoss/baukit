use anyhow::Result;

use super::{CheckContext, Finding, Rule};
use crate::compliance::{CATALOG_PATH, Catalog, OSCAL_PATH, oscal, references};

const NAME: &str = "compliance";

/// `compliance/controls.toml` is well formed, every `enforced_by` entry names a gate step, test
/// or file that exists, and the committed OSCAL component definition matches the catalog.
pub struct Compliance;

impl Rule for Compliance {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let Some(catalog) = Catalog::read(context.root)? else {
            return Ok(Vec::new());
        };
        let mut findings: Vec<Finding> = catalog
            .problems()?
            .into_iter()
            .map(|problem| Finding::error(NAME, CATALOG_PATH, problem))
            .collect();
        for control in &catalog.controls {
            for enforcement in &control.enforced_by {
                if let Some(problem) = references::missing(context.root, enforcement)? {
                    findings.push(Finding::error(
                        NAME,
                        CATALOG_PATH,
                        format!("{}: {problem}", control.id),
                    ));
                }
            }
        }
        if findings.is_empty() {
            let rendered = oscal::render(&catalog)?;
            let committed = references::read_optional(&context.root.join(OSCAL_PATH))?;
            if committed.as_deref() != Some(rendered.as_str()) {
                findings.push(Finding::error(
                    NAME,
                    OSCAL_PATH,
                    "missing or stale; run `baukit compliance oscal`",
                ));
            }
        }
        Ok(findings)
    }
}
