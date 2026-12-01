//! The `data-inventory.toml` schema and the rules a valid inventory follows.

use std::collections::BTreeMap;

use serde::Deserialize;

/// Where a product keeps its data inventory, relative to the product root.
pub const INVENTORY_PATH: &str = "data-inventory.toml";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    pub processing: Processing,
    #[serde(default)]
    pub purposes: BTreeMap<String, Purpose>,
    #[serde(default)]
    pub tables: BTreeMap<String, Table>,
    #[serde(default)]
    pub egress: BTreeMap<String, Destination>,
    #[serde(default)]
    pub store: Store,
}

/// Who processes the data and for whom, for the record of processing activities.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Processing {
    pub controller: String,
    pub contact: String,
    pub data_subjects: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Purpose {
    pub description: String,
    /// The app store purpose this maps to.
    pub store: StorePurpose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StorePurpose {
    AppFunctionality,
    AccountManagement,
    Analytics,
    ProductPersonalization,
    DeveloperAdvertising,
    ThirdPartyAdvertising,
    FraudPrevention,
    DeveloperCommunications,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    /// Key into `[purposes]`; columns may override it.
    pub purpose: String,
    pub retention: String,
    #[serde(default)]
    pub legal_basis: Option<String>,
    #[serde(default)]
    pub erasure: Option<Erasure>,
    #[serde(default)]
    pub export: Option<Export>,
    pub columns: BTreeMap<String, Column>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Column {
    pub category: Category,
    pub personal: bool,
    #[serde(default)]
    pub purpose: Option<String>,
    #[serde(default)]
    pub retention: Option<String>,
    #[serde(default)]
    pub legal_basis: Option<String>,
}

/// How the subject's rows leave the table when they ask for erasure.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Erasure {
    /// Text that must appear in the product's backend source, such as the `DELETE` statement or
    /// the baukit function that erases the rows.
    Delete {
        delete: String,
    },
    Exempt {
        exempt: String,
    },
}

/// How the subject gets a copy of their rows.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Export {
    /// `METHOD /path` that must exist in the product's OpenAPI schema.
    Route {
        route: String,
    },
    Exempt {
        exempt: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Category {
    /// Row ids and keys with no link to a person.
    Identifier,
    /// Timestamps, states, counters and other bookkeeping.
    Operational,
    /// The internal or provider id of a user account.
    UserId,
    Name,
    Email,
    Phone,
    /// Text and files the user creates in the product.
    UserContent,
    /// A keyed hash that identifies a user only together with the key.
    Pseudonymous,
    /// Session secrets and tokens.
    Credential,
    DeviceId,
    Purchase,
    Location,
    Health,
}

impl Category {
    /// Categories that always describe a person.
    #[must_use]
    pub fn always_personal(self) -> bool {
        !matches!(self, Self::Identifier | Self::Operational)
    }

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Identifier => "identifier",
            Self::Operational => "operational",
            Self::UserId => "user id",
            Self::Name => "name",
            Self::Email => "email address",
            Self::Phone => "phone number",
            Self::UserContent => "user content",
            Self::Pseudonymous => "pseudonymous id",
            Self::Credential => "credential",
            Self::DeviceId => "device id",
            Self::Purchase => "purchase history",
            Self::Location => "location",
            Self::Health => "health data",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Destination {
    /// Who receives the data, such as the company behind an API.
    pub recipient: String,
    pub role: RecipientRole,
    pub purpose: String,
    /// Where the recipient processes the data, such as `EU` or `US`.
    pub location: String,
    #[serde(default)]
    pub data: Vec<Category>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecipientRole {
    /// Processes personal data on the controller's behalf (GDPR Art. 28).
    Subprocessor,
    /// Infrastructure the controller runs itself.
    OwnInfrastructure,
    /// Receives data for its own purposes.
    ThirdParty,
}

/// App store answers that do not follow from the tables.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    #[serde(default)]
    pub account_deletion_url: String,
    #[serde(default)]
    pub tracking: bool,
    #[serde(default)]
    pub accessed_apis: Vec<AccessedApi>,
}

/// An iOS required-reason API the app calls, with Apple's reason codes.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessedApi {
    pub category: String,
    pub reasons: Vec<String>,
}

/// One classified column with its table defaults applied.
#[derive(Debug, Clone)]
pub struct ResolvedColumn<'a> {
    pub table: &'a str,
    pub column: &'a str,
    pub category: Category,
    pub personal: bool,
    pub purpose: &'a str,
    pub retention: &'a str,
    pub legal_basis: Option<&'a str>,
}

const LEGAL_BASES: [&str; 2] = ["Art. 6(1)(", "Art. 9(2)("];

impl Inventory {
    /// Every column with the table defaults applied, in table and column order.
    #[must_use]
    pub fn columns(&self) -> Vec<ResolvedColumn<'_>> {
        self.tables
            .iter()
            .flat_map(|(table_name, table)| {
                table
                    .columns
                    .iter()
                    .map(move |(column_name, column)| ResolvedColumn {
                        table: table_name,
                        column: column_name,
                        category: column.category,
                        personal: column.personal,
                        purpose: column.purpose.as_deref().unwrap_or(&table.purpose),
                        retention: column.retention.as_deref().unwrap_or(&table.retention),
                        legal_basis: column
                            .legal_basis
                            .as_deref()
                            .or(table.legal_basis.as_deref()),
                    })
            })
            .collect()
    }

    /// Problems inside the inventory, independent of the migrations and the code.
    #[must_use]
    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        for (field, value) in [
            ("processing.controller", &self.processing.controller),
            ("processing.contact", &self.processing.contact),
            ("processing.data_subjects", &self.processing.data_subjects),
        ] {
            if value.trim().is_empty() {
                problems.push(format!("{field} is empty"));
            }
        }
        for (key, purpose) in &self.purposes {
            if purpose.description.trim().is_empty() {
                problems.push(format!("purpose `{key}` has no description"));
            }
        }
        for column in self.columns() {
            problems.extend(self.column_problems(&column));
        }
        for (name, table) in &self.tables {
            problems.extend(coverage_problems(name, table));
        }
        for (name, destination) in &self.egress {
            if [
                &destination.recipient,
                &destination.purpose,
                &destination.location,
            ]
            .iter()
            .any(|value| value.trim().is_empty())
            {
                problems.push(format!(
                    "egress `{name}` needs a recipient, a purpose and a location"
                ));
            }
        }
        problems
    }

    fn column_problems(&self, column: &ResolvedColumn<'_>) -> Vec<String> {
        let name = format!("{}.{}", column.table, column.column);
        let mut problems = Vec::new();
        if !self.purposes.contains_key(column.purpose) {
            problems.push(format!(
                "{name} names purpose `{}`, which [purposes] does not define",
                column.purpose
            ));
        }
        if column.category.always_personal() && !column.personal {
            problems.push(format!(
                "{name} is a {} but is marked personal = false",
                column.category.label()
            ));
        }
        if column.retention.trim().is_empty() {
            problems.push(format!("{name} has no retention"));
        }
        if !column.personal {
            return problems;
        }
        match column.legal_basis {
            None => problems.push(format!("{name} is personal and needs a legal_basis")),
            Some(basis) if !LEGAL_BASES.iter().any(|prefix| basis.starts_with(prefix)) => {
                problems.push(format!(
                    "{name} has legal_basis `{basis}`; cite GDPR Art. 6(1)(x) or Art. 9(2)(x)"
                ));
            }
            Some(_) => {}
        }
        problems
    }

    /// Whether any column holds personal data.
    #[must_use]
    pub fn has_personal_data(&self) -> bool {
        self.columns().iter().any(|column| column.personal)
    }
}

fn coverage_problems(name: &str, table: &Table) -> Vec<String> {
    let mut problems = Vec::new();
    let personal = table.columns.values().any(|column| column.personal);
    if personal && table.erasure.is_none() {
        problems.push(format!(
            "table {name} holds personal data and needs `erasure = {{ delete = \"...\" }}` or `{{ exempt = \"reason\" }}`"
        ));
    }
    if personal && table.export.is_none() {
        problems.push(format!(
            "table {name} holds personal data and needs `export = {{ route = \"GET /path\" }}` or `{{ exempt = \"reason\" }}`"
        ));
    }
    let blank = |text: &str| text.trim().is_empty();
    let empty_erasure = match &table.erasure {
        Some(Erasure::Delete { delete: text } | Erasure::Exempt { exempt: text }) => blank(text),
        None => false,
    };
    let empty_export = match &table.export {
        Some(Export::Route { route: text } | Export::Exempt { exempt: text }) => blank(text),
        None => false,
    };
    if empty_erasure || empty_export {
        problems.push(format!("table {name} has an empty erasure or export entry"));
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"
[processing]
controller = "Example GmbH"
contact = "privacy@example.com"
data_subjects = "users"

[purposes.service]
description = "Run the product."
store = "app-functionality"
"#;

    fn problems(tables: &str) -> anyhow::Result<Vec<String>> {
        let inventory: Inventory = toml::from_str(&format!("{BASE}{tables}"))?;
        Ok(inventory.problems())
    }

    #[test]
    fn a_covered_personal_table_passes() -> anyhow::Result<()> {
        let found = problems(
            r#"
[tables.items]
purpose = "service"
retention = "until deleted"
legal_basis = "Art. 6(1)(b) GDPR"
erasure = { delete = "DELETE FROM items" }
export = { route = "GET /items" }
columns = { id = { category = "identifier", personal = false }, name = { category = "user-content", personal = true } }
"#,
        )?;
        assert!(found.is_empty(), "{found:?}");
        Ok(())
    }

    #[test]
    fn a_personal_table_without_erasure_or_export_fails() -> anyhow::Result<()> {
        let found = problems(
            r#"
[tables.items]
purpose = "service"
retention = "until deleted"
legal_basis = "Art. 6(1)(b) GDPR"
columns = { name = { category = "user-content", personal = true } }
"#,
        )?;
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(
            found
                .iter()
                .any(|problem| problem.contains("needs `erasure"))
        );
        assert!(
            found
                .iter()
                .any(|problem| problem.contains("needs `export"))
        );
        Ok(())
    }

    #[test]
    fn a_personal_category_marked_not_personal_fails() -> anyhow::Result<()> {
        let found = problems(
            r#"
[tables.items]
purpose = "service"
retention = "until deleted"
columns = { owner = { category = "user-id", personal = false } }
"#,
        )?;
        assert_eq!(
            found,
            ["items.owner is a user id but is marked personal = false"]
        );
        Ok(())
    }

    #[test]
    fn a_personal_column_needs_a_gdpr_legal_basis() -> anyhow::Result<()> {
        let found = problems(
            r#"
[tables.items]
purpose = "service"
retention = "until deleted"
erasure = { exempt = "kept as proof" }
export = { exempt = "nothing to export" }
columns = { a = { category = "email", personal = true }, b = { category = "email", personal = true, legal_basis = "consent" } }
"#,
        )?;
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].contains("items.a is personal and needs a legal_basis"));
        assert!(found[1].contains("legal_basis `consent`"));
        Ok(())
    }

    #[test]
    fn an_unknown_purpose_fails() -> anyhow::Result<()> {
        let found = problems(
            r#"
[tables.items]
purpose = "marketing"
retention = "until deleted"
columns = { id = { category = "identifier", personal = false } }
"#,
        )?;
        assert_eq!(
            found,
            ["items.id names purpose `marketing`, which [purposes] does not define"]
        );
        Ok(())
    }

    #[test]
    fn an_unknown_category_does_not_parse() {
        let parsed: Result<Inventory, _> = toml::from_str(&format!(
            "{BASE}[tables.t]\npurpose = \"service\"\nretention = \"x\"\ncolumns = {{ a = {{ category = \"secret-sauce\", personal = false }} }}\n"
        ));
        assert!(parsed.is_err());
    }
}
