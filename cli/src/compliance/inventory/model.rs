//! The `data-inventory.toml` schema and the rules a valid inventory follows.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use super::reports::{Report, report_problems};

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
    /// Webhooks that outside parties call.
    #[serde(default)]
    pub ingress: BTreeMap<String, Webhook>,
    /// Data an app sends that ends in no table.
    #[serde(default)]
    pub reports: BTreeMap<String, Report>,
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
    /// Find and fix errors in the app.
    Diagnostics,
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
    /// Code in the backend that loads the table's `confidential-prototype` columns as
    /// `baukit_audit::Confidential`, which audits each read.
    #[serde(default)]
    pub read_audit: Option<String>,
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
    /// A protection class above the category, one of [`DATA_CLASSES`].
    #[serde(default)]
    pub class: Option<String>,
}

/// Prototype data under TISAX (VDA ISA prototype protection): every read is audited.
pub const CONFIDENTIAL_PROTOTYPE: &str = "confidential-prototype";

/// The `baukit-audit` type that audits each read.
const AUDITED_TYPE: &str = "Confidential<";

/// The values `class` accepts.
pub const DATA_CLASSES: [&str; 1] = [CONFIDENTIAL_PROTOTYPE];

impl Column {
    #[must_use]
    pub fn is_confidential_prototype(&self) -> bool {
        self.class.as_deref() == Some(CONFIDENTIAL_PROTOTYPE)
    }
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
    /// The product's processes that open the connection.
    #[serde(default)]
    pub callers: BTreeSet<Caller>,
    /// The id of the recipient in the catalog of [`super::recipients`].
    #[serde(default)]
    pub recipient_id: Option<String>,
    /// Which side of the product opens the connection.
    #[serde(default)]
    pub side: Side,
    /// The config key that holds the address: a backend key such as `flags.ofrep_url`, or the name
    /// of a policy slot of the web or mobile app.
    #[serde(default)]
    pub config: Option<String>,
    /// The peer products behind this destination, by the `[app] name` of their `baukit.toml`.
    #[serde(default)]
    pub apps: BTreeSet<String>,
    /// Host names of a recipient the catalog lacks.
    #[serde(default)]
    pub hosts: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Side {
    /// A process of the backend, through `baukit-egress`.
    #[default]
    Server,
    /// The web or mobile app on the user's device.
    Client,
}

/// A route that an outside party calls to deliver data.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Webhook {
    /// Who calls the route, such as the company behind an API.
    pub sender: String,
    /// The id of the sender in the catalog of [`super::recipients`].
    #[serde(default)]
    pub recipient_id: Option<String>,
    /// `METHOD /path` as the product serves it.
    pub route: String,
    pub purpose: String,
    /// Where the sender processes the data, such as `EU` or `US`.
    pub location: String,
    #[serde(default)]
    pub data: Vec<Category>,
}

/// A process of the product that can call an egress destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Caller {
    Api,
    Worker,
    MigrationJob,
    /// A process that the product's chart does not deploy, such as a backup job of the cluster.
    OutsideChart,
}

impl Caller {
    /// The value `callers` takes in `data-inventory.toml`.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Api => "api",
            Self::Worker => "worker",
            Self::MigrationJob => "migration-job",
            Self::OutsideChart => "outside-chart",
        }
    }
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
    pub account_deletion_url: AccountDeletionUrl,
    #[serde(default)]
    pub tracking: bool,
    #[serde(default)]
    pub accessed_apis: Vec<AccessedApi>,
}

/// The page where a user deletes the account without the app, per environment.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountDeletionUrl {
    #[serde(default)]
    pub testing: String,
    /// The link that the store forms carry.
    #[serde(default)]
    pub production: String,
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
    pub class: Option<&'a str>,
}

const LEGAL_BASES: [&str; 2] = ["Art. 6(1)(", "Art. 9(2)("];

impl Inventory {
    /// Drops the calls of the product to itself, such as its readiness probe. No other party
    /// receives anything from them.
    pub fn remove_calls_to(&mut self, app: &str) {
        self.egress.retain(|_, entry| entry.recipient != app);
    }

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
                        class: column.class.as_deref(),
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
        for (name, report) in &self.reports {
            problems.extend(report_problems(self, name, report));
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
        if let Some(class) = column.class
            && !DATA_CLASSES.contains(&class)
        {
            problems.push(format!(
                "{name} names class `{class}`; known classes: {}",
                DATA_CLASSES.join(", ")
            ));
        }
        if !column.personal {
            return problems;
        }
        match column.legal_basis {
            None => problems.push(format!("{name} is personal and needs a legal_basis")),
            Some(basis) => problems.extend(legal_basis_problem(&name, basis)),
        }
        problems
    }

    /// Whether any column holds personal data.
    #[must_use]
    pub fn has_personal_data(&self) -> bool {
        self.columns().iter().any(|column| column.personal)
    }
}

pub(super) fn legal_basis_problem(name: &str, basis: &str) -> Option<String> {
    if LEGAL_BASES.iter().any(|prefix| basis.starts_with(prefix)) {
        return None;
    }
    Some(format!(
        "{name} has legal_basis `{basis}`; cite GDPR Art. 6(1)(x) or Art. 9(2)(x)"
    ))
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
    let confidential = table
        .columns
        .values()
        .any(Column::is_confidential_prototype);
    match table.read_audit.as_deref() {
        None if confidential => problems.push(format!(
            "table {name} has a {CONFIDENTIAL_PROTOTYPE} column and needs `read_audit = \"...\"` naming the code that loads it as Confidential<...>"
        )),
        Some(text) if !text.contains(AUDITED_TYPE) => problems.push(format!(
            "table {name}: read_audit must name code that uses {AUDITED_TYPE}...>"
        )),
        _ => {}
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

    const PROTOTYPES: &str = r#"
[tables.prototypes]
purpose = "service"
retention = "until the programme ends"
columns = { id = { category = "identifier", personal = false }, drawing = { category = "operational", personal = false, class = "CLASS" } }
"#;

    #[test]
    fn a_confidential_prototype_column_with_a_read_audit_passes() -> anyhow::Result<()> {
        let found = problems(
            &PROTOTYPES.replace("CLASS", CONFIDENTIAL_PROTOTYPE).replace(
                "columns =",
                "read_audit = \"drawing: Confidential<String>\"\ncolumns =",
            ),
        )?;
        assert!(found.is_empty(), "{found:?}");
        Ok(())
    }

    #[test]
    fn a_confidential_prototype_column_without_a_read_audit_fails() -> anyhow::Result<()> {
        let found = problems(&PROTOTYPES.replace("CLASS", CONFIDENTIAL_PROTOTYPE))?;
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0]
                .contains("prototypes has a confidential-prototype column and needs `read_audit")
        );
        Ok(())
    }

    #[test]
    fn a_read_audit_without_the_audited_type_fails() -> anyhow::Result<()> {
        let found = problems(
            &PROTOTYPES
                .replace("CLASS", CONFIDENTIAL_PROTOTYPE)
                .replace("columns =", "read_audit = \"drawing: String\"\ncolumns ="),
        )?;
        assert_eq!(
            found,
            ["table prototypes: read_audit must name code that uses Confidential<...>"]
        );
        Ok(())
    }

    #[test]
    fn an_unknown_class_fails() -> anyhow::Result<()> {
        let found = problems(&PROTOTYPES.replace("CLASS", "top-secret"))?;
        assert_eq!(
            found,
            ["prototypes.drawing names class `top-secret`; known classes: confidential-prototype"]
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
