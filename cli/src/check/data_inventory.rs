mod client_names;
mod global_keys;

use anyhow::Result;

use super::{CheckContext, Finding, Rule};
use crate::compliance::inventory::{self, Product};

const NAME: &str = "data-inventory";

/// `data-inventory.toml` classifies every column the migrations create, names no column they do
/// not, covers each personal table with erasure and export that exist in the code, lists every
/// egress destination under the literal name the code gives it, declares the error reports an app sends through the baukit telemetry client,
/// and matches the committed mobile privacy manifest. Every unique key of a synced table holds the
/// owner, unless `[data-inventory.global-keys]` in `baukit-check.toml` says why not.
pub struct DataInventory;

impl Rule for DataInventory {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let notes = inventory::notes(context.root)?
            .into_iter()
            .map(|note| Finding::note(NAME, &note.path, note.message));
        Ok(inventory::problems(context.root)?
            .into_iter()
            .map(|problem| Finding::error(NAME, &problem.path, problem.message))
            .chain(notes)
            .chain(client_names::findings(context.root)?)
            .chain(global_keys::findings(
                &Product::read(context.root)?,
                &context.config.data_inventory.global_keys,
            ))
            .collect())
    }
}
