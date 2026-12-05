use anyhow::Result;

use super::{CheckContext, Finding, Rule};
use crate::compliance::{
    CATALOG_PATH, Enforcement, OSCAL_PATH, RepositoryCatalog, oscal, read_repository_catalog,
    references,
};

const NAME: &str = "compliance";

/// `compliance/controls.toml` is well formed, every `enforced_by` entry names a gate step, test
/// or file that exists, and the committed OSCAL component definition matches a full catalog. A
/// product file adds controls to the baukit catalog; only its own entries are resolved.
pub struct Compliance;

impl Rule for Compliance {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let Some(repository) = read_repository_catalog(context.root)? else {
            return Ok(Vec::new());
        };
        let mut findings: Vec<Finding> = repository
            .problems()?
            .into_iter()
            .map(|problem| Finding::error(NAME, CATALOG_PATH, problem))
            .collect();
        for control in repository.own_controls() {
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
        if let RepositoryCatalog::Full(catalog) = &repository {
            for crypto in &catalog.crypto_uses {
                let file = Enforcement::File {
                    file: crypto.file.clone(),
                };
                if let Some(problem) = references::missing(context.root, &file)? {
                    findings.push(Finding::error(
                        NAME,
                        CATALOG_PATH,
                        format!("crypto `{}`: {problem}", crypto.name),
                    ));
                }
            }
        }
        if let (true, RepositoryCatalog::Full(catalog)) = (findings.is_empty(), &repository) {
            let rendered = oscal::render(catalog)?;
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
