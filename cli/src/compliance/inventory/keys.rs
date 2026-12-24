//! The primary keys, unique constraints and unique indexes a sequence of migrations leaves behind.
//!
//! [`super::sql::apply`] reports what it cannot read, so this reader skips it.

use std::collections::{BTreeMap, BTreeSet};

use super::sql::{identifier, parenthesized, split_top_level, statements, strip_keywords, words};

/// The unique keys of one table: the name of each and its columns.
type TableKeys = BTreeMap<String, BTreeSet<String>>;

/// The unique keys of every table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Keys(BTreeMap<String, TableKeys>);

impl Keys {
    /// The name and the columns of each unique key of `table`. An expression in an index counts
    /// with every name in it.
    pub fn of(&self, table: &str) -> impl Iterator<Item = (&str, &BTreeSet<String>)> {
        self.0
            .get(table)
            .into_iter()
            .flatten()
            .map(|(name, columns)| (name.as_str(), columns))
    }

    /// Applies the statements of one migration file.
    pub fn apply(&mut self, sql: &str) {
        for statement in statements(sql) {
            self.apply_statement(&statement);
        }
    }

    fn apply_statement(&mut self, statement: &str) {
        let mut rest = words(statement);
        let leading: Vec<String> = rest
            .iter()
            .take(3)
            .map(|word| word.to_uppercase())
            .collect();
        match leading
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["CREATE", "TABLE", ..] => self.create_table(statement),
            ["CREATE", "UNIQUE", "INDEX"] => self.create_index(statement),
            ["ALTER", "TABLE", ..] => self.alter_table(statement),
            ["ALTER", "INDEX", ..] => {
                rest.drain(..2);
                strip_keywords(&mut rest, &["IF", "EXISTS"]);
                if let [from, rename, to, target] = rest.as_slice()
                    && rename.eq_ignore_ascii_case("RENAME")
                    && to.eq_ignore_ascii_case("TO")
                {
                    self.rename_index(&identifier(from), identifier(target));
                }
            }
            ["DROP", "INDEX", ..] => {
                for name in dropped(rest) {
                    self.0.values_mut().for_each(|keys| {
                        keys.remove(&name);
                    });
                }
            }
            ["DROP", "TABLE", ..] => {
                for name in dropped(rest) {
                    self.0.remove(&name);
                }
            }
            _ => {}
        }
    }

    fn create_table(&mut self, statement: &str) {
        let Some((head, body)) = statement
            .find('(')
            .map(|open| statement.split_at(open))
            .and_then(|(head, rest)| Some((head, parenthesized(rest)?)))
        else {
            return;
        };
        let Some(table) = words(head).last().map(|name| identifier(name)) else {
            return;
        };
        if self.0.contains_key(&table) {
            return;
        }
        let keys = split_top_level(body, ',')
            .iter()
            .filter_map(|element| {
                table_constraint(&table, element).or_else(|| inline(&table, element))
            })
            .collect();
        self.0.insert(table, keys);
    }

    fn create_index(&mut self, statement: &str) {
        let Some((head, columns)) = statement
            .find('(')
            .map(|open| statement.split_at(open))
            .and_then(|(head, rest)| Some((head, columns(rest)?)))
        else {
            return;
        };
        let mut head = words(head);
        head.drain(..3);
        strip_keywords(&mut head, &["CONCURRENTLY", "IF", "NOT", "EXISTS"]);
        let Some(on) = head.iter().position(|word| word.eq_ignore_ascii_case("ON")) else {
            return;
        };
        let mut target = head.split_off(on);
        strip_keywords(&mut target, &["ON", "ONLY"]);
        let Some(table) = target.first().map(|name| identifier(name)) else {
            return;
        };
        let name = head
            .first()
            .map_or_else(|| default_name(&table, &columns), |name| identifier(name));
        self.0
            .entry(table)
            .or_default()
            .entry(name)
            .or_insert_with(|| columns.into_iter().collect());
    }

    fn alter_table(&mut self, statement: &str) {
        let mut head = words(statement);
        head.drain(..2);
        strip_keywords(&mut head, &["IF", "EXISTS", "ONLY"]);
        let Some(name) = head.first() else {
            return;
        };
        let Some(actions) = statement
            .find(name.as_str())
            .and_then(|start| statement.get(start + name.len()..))
        else {
            return;
        };
        let mut table = identifier(name);
        for action in split_top_level(actions, ',') {
            self.alter(&mut table, action.trim());
        }
    }

    fn alter(&mut self, table: &mut String, action: &str) {
        let mut rest = words(action);
        if rest.is_empty() {
            return;
        }
        let verb = rest.remove(0).to_uppercase();
        let keys = self.0.entry(table.clone()).or_default();
        match verb.as_str() {
            "ADD" => {
                let definition = action.get(verb.len()..).unwrap_or_default();
                if let Some(index) = adopted_index(&rest) {
                    adopt(keys, table, &rest, &index);
                } else if let Some((name, columns)) =
                    table_constraint(table, definition).or_else(|| added_column(table, definition))
                {
                    keys.insert(name, columns);
                }
            }
            "DROP" => {
                let constraint = rest
                    .first()
                    .is_some_and(|word| word.eq_ignore_ascii_case("CONSTRAINT"));
                strip_keywords(&mut rest, &["CONSTRAINT", "COLUMN", "IF", "EXISTS"]);
                let Some(name) = rest.first().map(|name| identifier(name)) else {
                    return;
                };
                if constraint {
                    keys.remove(&name);
                } else {
                    keys.retain(|_, columns| !columns.contains(&name));
                }
            }
            "RENAME" => {
                let constraint = rest
                    .first()
                    .is_some_and(|word| word.eq_ignore_ascii_case("CONSTRAINT"));
                strip_keywords(&mut rest, &["CONSTRAINT", "COLUMN"]);
                match rest.as_slice() {
                    [to, target] if to.eq_ignore_ascii_case("TO") => {
                        let moved = std::mem::take(keys);
                        self.0.remove(table);
                        *table = identifier(target);
                        self.0.insert(table.clone(), moved);
                    }
                    [from, _, target] if constraint => {
                        self.rename_index(&identifier(from), identifier(target));
                    }
                    [from, _, target] => {
                        for columns in keys.values_mut() {
                            if columns.remove(&identifier(from)) {
                                columns.insert(identifier(target));
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn rename_index(&mut self, from: &str, to: String) {
        if let Some((keys, columns)) = self
            .0
            .values_mut()
            .find_map(|keys| keys.remove(from).map(|columns| (keys, columns)))
        {
            keys.insert(to, columns);
        }
    }
}

/// The names a `DROP TABLE` or `DROP INDEX` statement lists.
fn dropped(mut statement: Vec<String>) -> Vec<String> {
    statement.drain(..2);
    strip_keywords(&mut statement, &["CONCURRENTLY", "IF", "EXISTS"]);
    statement
        .join(" ")
        .split(',')
        .filter_map(|name| name.split_whitespace().next())
        .map(identifier)
        .collect()
}

/// `[CONSTRAINT name] PRIMARY KEY (...)` or `UNIQUE (...)`.
fn table_constraint(table: &str, element: &str) -> Option<(String, BTreeSet<String>)> {
    let mut rest = words(element);
    let mut name = None;
    if rest
        .first()
        .is_some_and(|word| word.eq_ignore_ascii_case("CONSTRAINT"))
    {
        name = Some(identifier(rest.get(1)?));
        rest.drain(..2);
    }
    let kind = rest.first()?;
    let primary = kind.eq_ignore_ascii_case("PRIMARY");
    if !primary && !kind.eq_ignore_ascii_case("UNIQUE") {
        return None;
    }
    let columns = columns(element.get(element.find('(')?..)?)?;
    let name = name.unwrap_or_else(|| {
        if primary {
            format!("{table}_pkey")
        } else {
            default_name(table, &columns)
        }
    });
    Some((name, columns.into_iter().collect()))
}

/// A column definition with `PRIMARY KEY` or `UNIQUE` in it.
fn inline(table: &str, element: &str) -> Option<(String, BTreeSet<String>)> {
    let bare = split_top_level(element, ' ');
    let column = identifier(bare.first()?.trim());
    let has = |keyword: &str| {
        bare.iter()
            .flat_map(|part| part.split_whitespace())
            .skip(1)
            .any(|word| word.eq_ignore_ascii_case(keyword))
    };
    let name = if has("PRIMARY") {
        format!("{table}_pkey")
    } else if has("UNIQUE") {
        format!("{table}_{column}_key")
    } else {
        return None;
    };
    Some((name, BTreeSet::from([column])))
}

/// The column definition behind `ADD [COLUMN] [IF NOT EXISTS]`.
fn added_column(table: &str, definition: &str) -> Option<(String, BTreeSet<String>)> {
    let mut parts = split_top_level(definition.trim(), ' ');
    strip_keywords(&mut parts, &["COLUMN", "IF", "NOT", "EXISTS"]);
    inline(table, &parts.join(" "))
}

/// The index of `ADD CONSTRAINT name PRIMARY KEY USING INDEX index`.
fn adopted_index(action: &[String]) -> Option<String> {
    let using = action
        .windows(3)
        .find(|window| match window {
            [using, index, _] => {
                using.eq_ignore_ascii_case("USING") && index.eq_ignore_ascii_case("INDEX")
            }
            _ => false,
        })?
        .last()?;
    Some(identifier(using))
}

/// PostgreSQL renames an adopted index to the constraint.
fn adopt(keys: &mut TableKeys, table: &str, action: &[String], index: &str) {
    let Some(columns) = keys.remove(index) else {
        return;
    };
    let name = match action {
        [constraint, name, ..] if constraint.eq_ignore_ascii_case("CONSTRAINT") => identifier(name),
        [primary, ..] if primary.eq_ignore_ascii_case("PRIMARY") => format!("{table}_pkey"),
        _ => index.to_owned(),
    };
    keys.insert(name, columns);
}

/// Every name in the parentheses at the start of `text`, in order.
fn columns(text: &str) -> Option<Vec<String>> {
    Some(
        split_top_level(parenthesized(text)?, ',')
            .iter()
            .flat_map(|element| {
                if element.contains('(') {
                    words(&element.replace(',', " "))
                } else {
                    words(element).into_iter().take(1).collect()
                }
            })
            .map(|name| identifier(&name))
            .collect(),
    )
}

/// The name PostgreSQL gives a unique constraint without one.
fn default_name(table: &str, columns: &[String]) -> String {
    format!("{table}_{}_key", columns.join("_"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys_of(table: &str, sql: &str) -> Vec<String> {
        let mut keys = Keys::default();
        keys.apply(sql);
        keys.of(table)
            .map(|(name, columns)| {
                let columns: Vec<&str> = columns.iter().map(String::as_str).collect();
                format!("{name}({})", columns.join(","))
            })
            .collect()
    }

    #[test]
    fn create_table_reads_inline_and_table_constraints() {
        assert_eq!(
            keys_of(
                "notes",
                "CREATE TABLE IF NOT EXISTS public.notes (
                    id UUID DEFAULT gen_random_uuid() PRIMARY KEY,
                    slug TEXT NOT NULL UNIQUE,
                    note TEXT DEFAULT 'unique primary' CHECK (note <> 'UNIQUE'),
                    owner_id UUID REFERENCES owners (id),
                    UNIQUE (owner_id, slug),
                    CONSTRAINT notes_title UNIQUE NULLS NOT DISTINCT (note)
                );"
            ),
            [
                "notes_owner_id_slug_key(owner_id,slug)".to_owned(),
                "notes_pkey(id)".to_owned(),
                "notes_slug_key(slug)".to_owned(),
                "notes_title(note)".to_owned(),
            ]
        );
    }

    #[test]
    fn a_rebuilt_primary_key_replaces_the_old_one() {
        let created = "CREATE TABLE notes (id UUID PRIMARY KEY, owner_id UUID);";
        for rebuilt in [
            "ALTER TABLE notes DROP CONSTRAINT notes_pkey, ADD PRIMARY KEY (owner_id, id);",
            "CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS notes_new ON notes USING btree (owner_id, id);
             ALTER TABLE notes DROP CONSTRAINT IF EXISTS notes_pkey;
             ALTER TABLE ONLY notes ADD CONSTRAINT notes_pkey PRIMARY KEY USING INDEX notes_new;",
        ] {
            assert_eq!(
                keys_of("notes", &format!("{created}{rebuilt}")),
                ["notes_pkey(id,owner_id)"],
                "{rebuilt}"
            );
        }
    }

    #[test]
    fn renames_and_drops_follow_the_table() {
        let created = "CREATE TABLE notes (id UUID, user_id UUID);
            CREATE UNIQUE INDEX notes_id ON notes (id);
            CREATE UNIQUE INDEX notes_name ON notes (user_id, lower(name));";
        for (change, table, expected) in [
            (
                "ALTER TABLE notes RENAME COLUMN user_id TO owner_id; DROP INDEX notes_id;",
                "notes",
                vec!["notes_name(lower,name,owner_id)"],
            ),
            (
                "ALTER TABLE notes RENAME TO memos; ALTER INDEX notes_id RENAME TO memos_id;",
                "memos",
                vec!["memos_id(id)", "notes_name(lower,name,user_id)"],
            ),
            (
                "ALTER TABLE notes DROP COLUMN user_id;",
                "notes",
                vec!["notes_id(id)"],
            ),
            ("DROP TABLE notes;", "notes", vec![]),
        ] {
            assert_eq!(
                keys_of(table, &format!("{created}{change}")),
                expected,
                "{change}"
            );
        }
    }

    #[test]
    fn a_default_name_keeps_the_order_of_the_columns() {
        let created = "CREATE TABLE notes (slug TEXT, id UUID, UNIQUE (slug, id));";
        assert_eq!(keys_of("notes", created), ["notes_slug_id_key(id,slug)"]);
        assert!(
            keys_of(
                "notes",
                &format!("{created} ALTER TABLE notes DROP CONSTRAINT notes_slug_id_key;")
            )
            .is_empty()
        );
    }

    #[test]
    fn an_added_column_can_carry_a_key() {
        assert_eq!(
            keys_of(
                "notes",
                "CREATE TABLE notes (id UUID);
                 ALTER TABLE notes ADD COLUMN IF NOT EXISTS client_id UUID UNIQUE, ADD COLUMN body TEXT;"
            ),
            ["notes_client_id_key(client_id)"]
        );
    }
}
