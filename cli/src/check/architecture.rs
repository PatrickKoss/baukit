use anyhow::Result;

use super::{CheckContext, Finding, Rule};
use crate::architecture::{ARCHITECTURE_PATH, Drift, drift, drift_message};

const NAME: &str = "architecture";
const MANIFEST: &str = "baukit.toml";

/// A product's `docs/architecture.md` matches what `baukit architecture` renders from its files.
pub struct Architecture;

impl Rule for Architecture {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        if !context.root.join(MANIFEST).try_exists()? {
            return Ok(Vec::new());
        }
        let state = drift(context.root, ARCHITECTURE_PATH)?;
        Ok(match state {
            Drift::Current => Vec::new(),
            state => vec![Finding::error(
                NAME,
                ARCHITECTURE_PATH,
                drift_message(ARCHITECTURE_PATH, &state),
            )],
        })
    }
}
