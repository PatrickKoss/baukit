//! Unique keys of synced tables that leave out the owner.

use std::collections::BTreeMap;

use super::super::{CONFIG_FILE, Finding, maintenance::is_synced};
use super::NAME;
use crate::compliance::inventory::Product;

const OWNER: &str = "owner_id";
const SETTING: &str = "[data-inventory.global-keys]";

pub(super) fn findings(product: &Product, accepted: &BTreeMap<String, String>) -> Vec<Finding> {
    let global: BTreeMap<&str, String> = product
        .schema
        .iter()
        .filter(|(_, columns)| is_synced(columns))
        .filter_map(|(table, _)| Some((table.as_str(), global_keys(product, table)?)))
        .collect();
    let missing = global
        .iter()
        .filter(|(table, _)| !accepted.contains_key(**table))
        .map(|(table, keys)| {
            Finding::error(
                NAME,
                &product.migrations_dir,
                format!(
                    "synced table `{table}` has a unique key without `{OWNER}`: {keys}. A client picks the ID, so a second account learns that the first one has it. Key the table by `PRIMARY KEY ({OWNER}, id)` in a new migration (docs/guide/data-and-sync.md in baukit), or list the table in {SETTING} of {CONFIG_FILE} with a reason"
                ),
            )
        });
    let stale = accepted.iter().filter_map(|(table, reason)| {
        let problem = if reason.trim().is_empty() {
            "has no reason; say why another account learns nothing from the key"
        } else if !global.contains_key(table.as_str()) {
            "is no synced table with a unique key without the owner; remove the entry"
        } else {
            return None;
        };
        Some(Finding::error(
            NAME,
            CONFIG_FILE,
            format!("{SETTING} `{table}` {problem}"),
        ))
    });
    missing.chain(stale).collect()
}

fn global_keys(product: &Product, table: &str) -> Option<String> {
    let keys: Vec<String> = product
        .keys
        .of(table)
        .filter(|(_, columns)| !columns.contains(OWNER))
        .map(|(name, columns)| {
            let columns: Vec<&str> = columns.iter().map(String::as_str).collect();
            format!("`{name}` ({})", columns.join(", "))
        })
        .collect();
    (!keys.is_empty()).then(|| keys.join(", "))
}
