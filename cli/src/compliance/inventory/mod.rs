//! The product data inventory (`data-inventory.toml`): every column of every migration table,
//! classified, plus the outbound destinations that receive data.
//!
//! Erasure and export coverage lives in the inventory itself: each table with a personal column
//! names the text in the backend source that deletes the subject's rows (or why it is exempt) and
//! the OpenAPI route that returns them (or why it is exempt). The check resolves both against the
//! product, so a renamed route or a removed `DELETE` fails it.

pub mod documents;
pub mod model;
pub mod product;
pub mod sql;
pub mod stores;

use std::{fs, io, path::Path};

use anyhow::{Context, Result};

pub use model::{INVENTORY_PATH, Inventory};
pub use product::Product;

use model::{Erasure, Export};

/// Where the mobile app keeps the privacy manifest that `app.config.ts` passes to Expo.
pub const MOBILE_PRIVACY_MANIFEST: &str = "mobile/privacy-manifest.json";
pub const MOBILE_APP_CONFIG: &str = "mobile/app.config.ts";

/// A problem with a path relative to the product root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub path: String,
    pub message: String,
}

impl Problem {
    fn new(path: &str, message: impl Into<String>) -> Self {
        Self {
            path: path.to_owned(),
            message: message.into(),
        }
    }
}

/// Reads `data-inventory.toml` under `root`, or `None` when the product has none.
///
/// # Errors
///
/// Returns an error when the file exists but cannot be read or parsed.
pub fn read(root: &Path) -> Result<Option<Inventory>> {
    let path = root.join(INVENTORY_PATH);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read {}", path.display()));
        }
    };
    toml::from_str(&text)
        .map(Some)
        .with_context(|| format!("failed to parse {INVENTORY_PATH}"))
}

/// Every way the inventory under `root` disagrees with itself, the migrations, the backend code,
/// the OpenAPI schema and the committed mobile privacy manifest.
///
/// # Errors
///
/// Returns an error when a file exists but cannot be read or parsed.
pub fn problems(root: &Path) -> Result<Vec<Problem>> {
    let product = Product::read(root)?;
    let inventory = read(root)?;
    let mut problems = mobile_manifest_problems(root, inventory.as_ref())?;
    let Some(inventory) = inventory else {
        if product.has_migrations {
            problems.push(Problem::new(
                INVENTORY_PATH,
                format!(
                    "missing; every column in {} needs a classification",
                    product.migrations_dir
                ),
            ));
        }
        return Ok(problems);
    };
    problems.extend(
        inventory
            .problems()
            .into_iter()
            .map(|message| Problem::new(INVENTORY_PATH, message)),
    );
    problems.extend(
        product
            .migration_problems
            .iter()
            .map(|problem| Problem::new(&problem.path, problem.message.clone())),
    );
    if product.migration_problems.is_empty() {
        problems.extend(column_problems(&inventory, &product));
    }
    problems.extend(coverage_problems(&inventory, &product));
    problems.extend(destination_problems(&inventory, &product));
    Ok(problems)
}

fn column_problems(inventory: &Inventory, product: &Product) -> Vec<Problem> {
    let mut problems = Vec::new();
    for (table, columns) in &product.schema {
        let classified = inventory.tables.get(table);
        for column in columns {
            if !classified.is_some_and(|entry| entry.columns.contains_key(column)) {
                problems.push(Problem::new(
                    INVENTORY_PATH,
                    format!(
                        "{table}.{column} from {} is not classified",
                        product.migrations_dir
                    ),
                ));
            }
        }
    }
    for (table, entry) in &inventory.tables {
        let migrated = product.schema.get(table);
        for column in entry.columns.keys() {
            if !migrated.is_some_and(|columns| columns.contains(column)) {
                problems.push(Problem::new(
                    INVENTORY_PATH,
                    format!(
                        "{table}.{column} is stale: no migration in {} creates it",
                        product.migrations_dir
                    ),
                ));
            }
        }
    }
    problems
}

fn coverage_problems(inventory: &Inventory, product: &Product) -> Vec<Problem> {
    let mut problems = Vec::new();
    for (table, entry) in &inventory.tables {
        if let Some(Erasure::Delete { delete }) = &entry.erasure
            && !product.backend_source.contains(delete.as_str())
        {
            problems.push(Problem::new(
                INVENTORY_PATH,
                format!("{table}: erasure text `{delete}` does not appear in the backend source"),
            ));
        }
        if let Some(Export::Route { route }) = &entry.export
            && !product.routes.contains(route)
        {
            problems.push(Problem::new(
                INVENTORY_PATH,
                format!("{table}: export route `{route}` is not in the OpenAPI schema"),
            ));
        }
    }
    problems
}

fn destination_problems(inventory: &Inventory, product: &Product) -> Vec<Problem> {
    let mut problems = Vec::new();
    for (name, origin) in &product.destinations {
        if !inventory.egress.contains_key(name) {
            problems.push(Problem::new(
                INVENTORY_PATH,
                format!("egress destination `{name}` from {origin} is not listed in [egress]"),
            ));
        }
    }
    for name in inventory.egress.keys() {
        if !product.destinations.contains_key(name) {
            problems.push(Problem::new(
                INVENTORY_PATH,
                format!("[egress.{name}] is stale: neither the backend nor a baukit crate it uses opens it"),
            ));
        }
    }
    problems
}

fn mobile_manifest_problems(root: &Path, inventory: Option<&Inventory>) -> Result<Vec<Problem>> {
    if !root.join(MOBILE_APP_CONFIG).is_file() {
        return Ok(Vec::new());
    }
    let expected = stores::expo_privacy_manifest(inventory)?;
    let path = root.join(MOBILE_PRIVACY_MANIFEST);
    let committed = match fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read {}", path.display()));
        }
    };
    if committed.as_deref() == Some(expected.as_str()) {
        return Ok(Vec::new());
    }
    Ok(vec![Problem::new(
        MOBILE_PRIVACY_MANIFEST,
        "missing or stale; run `baukit compliance render`",
    )])
}
