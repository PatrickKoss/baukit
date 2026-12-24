//! Synced tables: the column that names the owner, and the tables a `TombstoneTable` list purges.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

use regex::Regex;

/// The columns that can name the owner of a synced row. A table with several of them belongs to the
/// first one, the name the sync protocol uses.
const OWNER_COLUMNS: [&str; 2] = ["owner_id", "user_id"];
const TOMBSTONE_COLUMNS: [&str; 2] = ["revision", "deleted_at"];

static LITERAL: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r#"\bTombstoneTable\s*::\s*new\s*\(\s*"(\w+)""#));
static FIELD: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"\bTombstoneTable\s*::\s*new\s*\(\s*\w+(?:\s*\.\s*(\w+))+\s*,"));
static FIELD_VALUE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r#"\b(\w+)\s*:\s*"(\w+)""#));
static MACRO: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"\bmacro_rules\s*!\s*(\w+)\s*\{"));
static MACRO_ENTRY: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"\bTombstoneTable\s*::\s*new\s*\(\s*\$"));
static MACRO_CALL: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r#"\b(\w+)\s*!\s*[(\[{]\s*"(\w+)""#));

/// The owner column of a table that is synced to clients, or `None` for any other table.
pub(in crate::check) fn owner_column(columns: &BTreeSet<String>) -> Option<&'static str> {
    TOMBSTONE_COLUMNS
        .iter()
        .all(|column| columns.contains(*column))
        .then_some(OWNER_COLUMNS)?
        .into_iter()
        .find(|owner| columns.contains(*owner))
}

/// The tables the backend builds a `TombstoneTable` for. The name is a literal, the argument of a
/// macro that builds the entry, or a field that the product fills with literals elsewhere.
#[derive(Debug, Default)]
pub(super) struct TombstoneTables {
    literals: BTreeSet<String>,
    macros: BTreeSet<String>,
    macro_calls: BTreeMap<String, BTreeSet<String>>,
    fields: BTreeSet<String>,
    field_values: BTreeMap<String, BTreeSet<String>>,
}

impl TombstoneTables {
    /// Reads one file: `text` without comments, and `code`, the same text with blanked strings.
    pub(super) fn read(&mut self, text: &str, code: &str) -> Result<(), regex::Error> {
        self.literals.extend(names(&LITERAL, text)?);
        self.fields.extend(names(&FIELD, code)?);
        let entry = MACRO_ENTRY.as_ref().map_err(Clone::clone)?;
        for found in MACRO.as_ref().map_err(Clone::clone)?.captures_iter(code) {
            let (whole, [name]) = found.extract();
            let start = found.get(0).map_or(0, |all| all.start()) + whole.len();
            if entry.is_match(braced(code.get(start..).unwrap_or_default())) {
                self.macros.insert(name.to_owned());
            }
        }
        collect(&MACRO_CALL, text, &mut self.macro_calls)?;
        collect(&FIELD_VALUE, text, &mut self.field_values)
    }

    pub(super) fn contains(&self, table: &str) -> bool {
        let given = |names: &BTreeSet<String>, values: &BTreeMap<String, BTreeSet<String>>| {
            names
                .iter()
                .filter_map(|name| values.get(name))
                .any(|tables| tables.contains(table))
        };
        self.literals.contains(table)
            || given(&self.macros, &self.macro_calls)
            || given(&self.fields, &self.field_values)
    }
}

type Pattern = LazyLock<Result<Regex, regex::Error>>;

fn names(pattern: &Pattern, text: &str) -> Result<Vec<String>, regex::Error> {
    let pattern = pattern.as_ref().map_err(Clone::clone)?;
    Ok(pattern
        .captures_iter(text)
        .filter_map(|found| Some(found.get(1)?.as_str().to_owned()))
        .collect())
}

fn collect(
    pattern: &Pattern,
    text: &str,
    values: &mut BTreeMap<String, BTreeSet<String>>,
) -> Result<(), regex::Error> {
    let pattern = pattern.as_ref().map_err(Clone::clone)?;
    for found in pattern.captures_iter(text) {
        let (_, [name, value]) = found.extract();
        values
            .entry(name.to_owned())
            .or_default()
            .insert(value.to_owned());
    }
    Ok(())
}

/// The part of `code` before the brace that closes the block it starts in.
fn braced(code: &str) -> &str {
    let mut depth = 1_usize;
    let end = code.char_indices().find_map(|(index, character)| {
        match character {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        (depth == 0).then_some(index)
    });
    end.and_then(|end| code.get(..end)).unwrap_or(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{doctor_layout::symbols, identity::uncommented};

    fn listed(table: &str, files: &[&str]) -> Result<bool, regex::Error> {
        let mut tables = TombstoneTables::default();
        for file in files {
            tables.read(&uncommented(file, true), &symbols(file, true))?;
        }
        Ok(tables.contains(table))
    }

    #[test]
    fn the_owner_column_needs_the_other_sync_columns() {
        for (columns, owner) in [
            (
                &["owner_id", "revision", "deleted_at"][..],
                Some("owner_id"),
            ),
            (&["user_id", "revision", "deleted_at"], Some("user_id")),
            (
                &["user_id", "owner_id", "revision", "deleted_at"],
                Some("owner_id"),
            ),
            (&["account_id", "revision", "deleted_at"], None),
            (&["user_id", "deleted_at"], None),
        ] {
            let set = columns.iter().map(|column| (*column).to_owned()).collect();
            assert_eq!(owner_column(&set), owner, "{columns:?}");
        }
    }

    #[test]
    fn a_macro_that_builds_the_entry_names_its_tables() -> Result<(), regex::Error> {
        let built = r#"macro_rules! entry { ($t:literal) => { TombstoneTable::new($t, concat!("{", $t), D) }; }"#;
        let calls =
            r#"const T: [TombstoneTable; 1] = [entry!("notes")]; fn p() { other!("tags"); }"#;
        assert!(listed("notes", &[calls, built])?);
        assert!(!listed("notes", &[calls])?);
        assert!(!listed("tags", &[calls, built])?);
        let next = "macro_rules! other { ($t:literal) => { $t }; }\n";
        assert!(!listed("tags", &[calls, &format!("{next}{built}")])?);
        Ok(())
    }

    #[test]
    fn a_field_that_holds_the_name_names_its_tables() -> Result<(), regex::Error> {
        let built = "fn p() { all.map(|table| TombstoneTable::new(table.name, table.select, D)); }";
        let filled = r#"const NOTES: Entity = Entity { name: "notes", label: "tags" };"#;
        assert!(listed("notes", &[built, filled])?);
        assert!(!listed("notes", &[filled])?);
        assert!(!listed("tags", &[built, filled])?);
        assert!(!listed("notes", &[built, &format!("// {filled}")])?);
        Ok(())
    }
}
