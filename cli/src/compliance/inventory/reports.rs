//! Reports an app sends that end in no table, such as error reports (`[reports.<name>]`).

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use super::model::{Inventory, StorePurpose, legal_basis_problem};

/// Data an app sends that the product keeps outside its tables.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    /// Key into `[purposes]`.
    pub purpose: String,
    pub description: String,
    pub data: BTreeSet<ReportData>,
    /// Whether the report can be tied to the person who sent it.
    pub linked: bool,
    /// Whether a user can use the app without sending the report.
    pub optional: bool,
    pub retention: String,
    pub legal_basis: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReportData {
    /// Crash logs: the app stopped or a screen failed on an error nobody handled.
    Crash,
    /// Other technical diagnostics, such as handled errors.
    Diagnostics,
}

impl ReportData {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Crash => "crash logs",
            Self::Diagnostics => "diagnostics",
        }
    }
}

/// The store answers for one kind of report data, over every report that carries it.
#[derive(Debug, Default)]
pub struct Disclosure {
    pub purposes: BTreeSet<StorePurpose>,
    pub linked: bool,
    pub required: bool,
}

/// What the reports send, per kind of data, because a store form has one answer for each.
#[must_use]
pub fn disclosures(inventory: &Inventory) -> BTreeMap<ReportData, Disclosure> {
    let mut disclosures: BTreeMap<ReportData, Disclosure> = BTreeMap::new();
    for report in inventory.reports.values() {
        let purpose = inventory.purposes.get(&report.purpose);
        for data in &report.data {
            let disclosure = disclosures.entry(*data).or_default();
            disclosure
                .purposes
                .extend(purpose.map(|purpose| purpose.store));
            disclosure.linked |= report.linked;
            disclosure.required |= !report.optional;
        }
    }
    disclosures
}

/// Problems of one report, independent of the app's code.
pub(super) fn report_problems(inventory: &Inventory, key: &str, report: &Report) -> Vec<String> {
    let name = format!("report `{key}`");
    let mut problems = Vec::new();
    if !inventory.purposes.contains_key(&report.purpose) {
        problems.push(format!(
            "{name} names purpose `{}`, which [purposes] does not define",
            report.purpose
        ));
    }
    if report.description.trim().is_empty() {
        problems.push(format!("{name} has no description"));
    }
    if report.data.is_empty() {
        problems.push(format!(
            "{name} names no data; list `crash`, `diagnostics` or both"
        ));
    }
    if report.retention.trim().is_empty() {
        problems.push(format!("{name} has no retention"));
    }
    problems.extend(legal_basis_problem(&name, &report.legal_basis));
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

[purposes.diagnostics]
description = "Find errors."
store = "diagnostics"
"#;

    const REPORT: &str = r#"
[reports.client-errors]
purpose = "diagnostics"
description = "Error reports."
data = ["crash", "diagnostics"]
linked = false
optional = false
retention = "14 days"
legal_basis = "Art. 6(1)(f) GDPR"
"#;

    fn parse(report: &str) -> Result<Inventory, toml::de::Error> {
        toml::from_str(&format!("{BASE}{report}"))
    }

    fn parse_error(from: &str, to: &str) -> String {
        parse(&REPORT.replace(from, to))
            .expect_err("the report must not parse")
            .to_string()
    }

    #[test]
    fn a_complete_report_passes_with_each_answer_for_linked() -> anyhow::Result<()> {
        for linked in [true, false] {
            let inventory =
                parse(&REPORT.replace("linked = false", &format!("linked = {linked}")))?;
            assert_eq!(inventory.problems(), Vec::<String>::new());
            assert_eq!(inventory.reports["client-errors"].linked, linked);
        }
        Ok(())
    }

    #[test]
    fn an_unknown_value_names_the_allowed_ones() {
        let data = parse_error("\"crash\", ", "\"screenshots\", ");
        assert!(
            data.contains("unknown variant `screenshots`, expected `crash` or `diagnostics`"),
            "{data}"
        );
        for value in ["\"yes\"", "1"] {
            let linked = parse_error("linked = false", &format!("linked = {value}"));
            assert!(linked.contains("expected a boolean"), "{linked}");
        }
        let purpose = toml::from_str::<Inventory>(
            &BASE.replace("store = \"diagnostics\"", "store = \"debugging\""),
        )
        .expect_err("the purpose must not parse")
        .to_string();
        assert!(
            purpose.contains("unknown variant `debugging`")
                && purpose.contains("`app-functionality`")
                && purpose.contains("`diagnostics`"),
            "{purpose}"
        );
        let field = parse_error("optional = false", "optional = false\nidentity = true");
        assert!(field.contains("unknown field `identity`"), "{field}");
    }

    #[test]
    fn every_field_is_required() {
        for field in [
            "purpose",
            "description",
            "data",
            "linked",
            "optional",
            "retention",
            "legal_basis",
        ] {
            let text: String = REPORT
                .lines()
                .filter(|line| !line.starts_with(&format!("{field} =")))
                .map(|line| format!("{line}\n"))
                .collect();
            let error = parse(&text)
                .expect_err("the report must not parse")
                .to_string();
            assert!(
                error.contains(&format!("missing field `{field}`")),
                "{error}"
            );
        }
    }

    #[test]
    fn a_report_is_held_to_the_rules_of_a_column() -> anyhow::Result<()> {
        let inventory = parse(
            r#"
[reports.client-errors]
purpose = "missing"
description = " "
data = []
linked = true
optional = false
retention = ""
legal_basis = "legitimate interest"
"#,
        )?;
        assert_eq!(
            inventory.problems(),
            [
                "report `client-errors` names purpose `missing`, which [purposes] does not define",
                "report `client-errors` has no description",
                "report `client-errors` names no data; list `crash`, `diagnostics` or both",
                "report `client-errors` has no retention",
                "report `client-errors` has legal_basis `legitimate interest`; cite GDPR Art. 6(1)(x) or Art. 9(2)(x)",
            ]
        );
        Ok(())
    }
}
