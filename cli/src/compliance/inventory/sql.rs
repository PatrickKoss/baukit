//! Reads the tables and columns a sequence of PostgreSQL migrations leaves behind.
//!
//! This is not a SQL parser. It splits statements, recognises the statements that create, change
//! or drop tables and columns, and knows a fixed list of statements that leave columns alone.
//! Anything else is an error naming the statement, so an unknown change never slips past the
//! inventory.

use std::collections::{BTreeMap, BTreeSet};

/// Tables and their columns after every migration ran.
pub type Schema = BTreeMap<String, BTreeSet<String>>;

/// A statement the reader does not understand, or a change it cannot apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlError {
    pub statement: usize,
    pub message: String,
}

impl std::fmt::Display for SqlError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "statement {}: {}", self.statement, self.message)
    }
}

/// Statements that never add, rename or drop a table column. Views, materialized ones included,
/// are left out of the inventory: every column they show comes from a classified table. A `WITH`
/// statement is a query or DML, which PostgreSQL never lets carry DDL.
const NEUTRAL: &[&[&str]] = &[
    &["CREATE", "INDEX"],
    &["CREATE", "UNIQUE", "INDEX"],
    &["DROP", "INDEX"],
    &["ALTER", "INDEX"],
    &["REINDEX"],
    &["COMMENT", "ON"],
    &["CREATE", "FUNCTION"],
    &["CREATE", "OR", "REPLACE", "FUNCTION"],
    &["CREATE", "PROCEDURE"],
    &["CREATE", "OR", "REPLACE", "PROCEDURE"],
    &["DROP", "FUNCTION"],
    &["DROP", "PROCEDURE"],
    &["ALTER", "FUNCTION"],
    &["ALTER", "PROCEDURE"],
    &["CREATE", "TRIGGER"],
    &["CREATE", "CONSTRAINT", "TRIGGER"],
    &["CREATE", "OR", "REPLACE", "TRIGGER"],
    &["DROP", "TRIGGER"],
    &["CREATE", "SEQUENCE"],
    &["ALTER", "SEQUENCE"],
    &["DROP", "SEQUENCE"],
    &["CREATE", "TYPE"],
    &["ALTER", "TYPE"],
    &["DROP", "TYPE"],
    &["CREATE", "EXTENSION"],
    &["CREATE", "VIEW"],
    &["CREATE", "OR", "REPLACE", "VIEW"],
    &["DROP", "VIEW"],
    &["ALTER", "VIEW"],
    &["ALTER", "MATERIALIZED", "VIEW"],
    &["CREATE", "MATERIALIZED", "VIEW"],
    &["REFRESH", "MATERIALIZED", "VIEW"],
    &["DROP", "MATERIALIZED", "VIEW"],
    &["CREATE", "SCHEMA"],
    &["CREATE", "POLICY"],
    &["ALTER", "POLICY"],
    &["DROP", "POLICY"],
    &["CREATE", "ROLE"],
    &["ALTER", "ROLE"],
    &["DROP", "ROLE"],
    &["GRANT"],
    &["REVOKE"],
    &["ALTER", "DEFAULT", "PRIVILEGES"],
    &["SET"],
    &["RESET"],
    &["INSERT"],
    &["UPDATE"],
    &["DELETE"],
    &["SELECT"],
    &["WITH"],
    &["ANALYZE"],
    &["BEGIN"],
    &["COMMIT"],
];

/// Words inside a `DO` block that would change columns the reader cannot follow.
const DO_BLOCK_CHANGES: [&str; 5] = [
    "ADD COLUMN",
    "DROP COLUMN",
    "RENAME",
    "CREATE TABLE",
    "DROP TABLE",
];

/// Applies the statements of one migration file to `schema`.
///
/// # Errors
///
/// Returns the first statement the reader does not support or that names an unknown table.
pub fn apply(schema: &mut Schema, sql: &str) -> Result<(), SqlError> {
    for (index, statement) in statements(sql).iter().enumerate() {
        let number = index + 1;
        apply_statement(schema, statement).map_err(|message| SqlError {
            statement: number,
            message,
        })?;
    }
    Ok(())
}

fn apply_statement(schema: &mut Schema, statement: &str) -> Result<(), String> {
    let words = words(statement);
    let upper: Vec<String> = words.iter().map(|word| word.to_uppercase()).collect();
    let starts = |prefix: &[&str]| {
        upper.len() >= prefix.len() && prefix.iter().zip(&upper).all(|(want, have)| want == have)
    };
    if starts(&["CREATE", "TABLE"]) {
        return create_table(schema, statement);
    }
    if starts(&["ALTER", "TABLE"]) {
        return alter_table(schema, statement);
    }
    if starts(&["DROP", "TABLE"]) {
        return drop_tables(schema, &words);
    }
    if starts(&["CREATE", "TEMP", "TABLE"]) || starts(&["CREATE", "TEMPORARY", "TABLE"]) {
        return Ok(());
    }
    if starts(&["DO"]) {
        return check_do_block(statement);
    }
    if NEUTRAL.iter().any(|prefix| starts(prefix)) {
        return Ok(());
    }
    Err(format!(
        "unsupported statement `{}`",
        words.iter().take(3).cloned().collect::<Vec<_>>().join(" ")
    ))
}

fn create_table(schema: &mut Schema, statement: &str) -> Result<(), String> {
    let open = statement
        .find('(')
        .ok_or("CREATE TABLE without a column list is not supported")?;
    let (head, rest) = statement.split_at(open);
    let mut head_words = words(head);
    head_words.drain(..2);
    strip_keywords(&mut head_words, &["IF", "NOT", "EXISTS"]);
    let [name] = head_words.as_slice() else {
        return Err(format!("cannot read the table name in `{}`", head.trim()));
    };
    let body = parenthesized(rest).ok_or("unbalanced parentheses in CREATE TABLE")?;
    let table = identifier(name);
    let mut columns = BTreeSet::new();
    for element in split_top_level(body, ',') {
        let element_words = words(&element);
        let Some(first) = element_words.first() else {
            continue;
        };
        let first_upper = first.to_uppercase();
        if [
            "CONSTRAINT",
            "PRIMARY",
            "UNIQUE",
            "CHECK",
            "FOREIGN",
            "EXCLUDE",
        ]
        .contains(&first_upper.as_str())
        {
            continue;
        }
        if first_upper == "LIKE" {
            return Err(format!(
                "table {table} copies its columns with LIKE, which is not supported; list the columns"
            ));
        }
        columns.insert(identifier(first));
    }
    if schema.insert(table.clone(), columns).is_some() && !mentions_if_not_exists(head) {
        return Err(format!("table {table} is created twice"));
    }
    Ok(())
}

fn mentions_if_not_exists(head: &str) -> bool {
    head.to_uppercase().contains("IF NOT EXISTS")
}

fn alter_table(schema: &mut Schema, statement: &str) -> Result<(), String> {
    let all = words(statement);
    let mut head = all.get(2..).unwrap_or_default().to_vec();
    strip_keywords(&mut head, &["IF", "EXISTS", "ONLY"]);
    let Some(name) = head.first() else {
        return Err("ALTER TABLE without a table name".to_owned());
    };
    let table = identifier(name);
    let skipped = all.len() - head.len() + 1;
    for action in split_top_level(skip_words(statement, skipped), ',') {
        alter_action(schema, &table, &action)?;
    }
    Ok(())
}

/// `text` after its first `count` whitespace-separated words.
fn skip_words(text: &str, count: usize) -> &str {
    let mut rest = text.trim_start();
    for _ in 0..count {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        rest = rest.get(end..).unwrap_or_default().trim_start();
    }
    rest
}

fn alter_action(schema: &mut Schema, table: &str, action: &str) -> Result<(), String> {
    let mut action_words = words(action);
    let upper: Vec<String> = action_words
        .iter()
        .map(|word| word.to_uppercase())
        .collect();
    let verb = upper.first().map_or("", String::as_str);
    let object = upper.get(1).map_or("", String::as_str);
    let columns = schema
        .get_mut(table)
        .ok_or_else(|| format!("an alter statement names unknown table {table}"))?;
    match (verb, object) {
        ("ADD", "CONSTRAINT" | "PRIMARY" | "UNIQUE" | "CHECK" | "FOREIGN" | "EXCLUDE")
        | ("DROP", "CONSTRAINT")
        | ("RENAME", "CONSTRAINT")
        | ("ALTER", _)
        | ("FORCE", "ROW")
        | ("NO", "FORCE")
        | ("VALIDATE" | "OWNER" | "ENABLE" | "DISABLE" | "REPLICA" | "CLUSTER", _)
        | ("SET" | "RESET", _) => Ok(()),
        ("ADD", _) => {
            action_words.remove(0);
            strip_keywords(&mut action_words, &["COLUMN", "IF", "NOT", "EXISTS"]);
            let column = action_words.first().ok_or("ADD COLUMN without a name")?;
            columns.insert(identifier(column));
            Ok(())
        }
        ("DROP", _) => {
            action_words.remove(0);
            strip_keywords(&mut action_words, &["COLUMN", "IF", "EXISTS"]);
            let column = action_words.first().ok_or("DROP COLUMN without a name")?;
            columns.remove(&identifier(column));
            Ok(())
        }
        ("RENAME", "TO") => {
            let target = action_words.get(2).ok_or("RENAME TO without a name")?;
            let moved = schema.remove(table).unwrap_or_default();
            schema.insert(identifier(target), moved);
            Ok(())
        }
        ("RENAME", _) => {
            action_words.remove(0);
            strip_keywords(&mut action_words, &["COLUMN"]);
            let [from, to_keyword, to] = action_words.as_slice() else {
                return Err(format!("cannot read `{}`", action.trim()));
            };
            if !to_keyword.eq_ignore_ascii_case("TO") || !columns.remove(&identifier(from)) {
                return Err(format!("cannot rename column in `{}`", action.trim()));
            }
            columns.insert(identifier(to));
            Ok(())
        }
        _ => Err(format!(
            "unsupported ALTER TABLE action `{}`",
            action_words.join(" ")
        )),
    }
}

fn drop_tables(schema: &mut Schema, statement_words: &[String]) -> Result<(), String> {
    let mut names = statement_words.get(2..).unwrap_or_default().to_vec();
    strip_keywords(&mut names, &["IF", "EXISTS"]);
    for name in names.join(" ").split(',') {
        let name = name.split_whitespace().next().unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        schema.remove(&identifier(name));
    }
    Ok(())
}

/// A `DO` block may drop a temporary table it created itself; that never touches the schema.
fn check_do_block(statement: &str) -> Result<(), String> {
    let mut upper = statement.to_uppercase();
    for temporary in temporary_tables(&upper) {
        upper = upper.replace(&["DROP TABLE ", temporary.as_str()].concat(), "");
        upper = upper.replace(&["DROP TABLE IF EXISTS ", temporary.as_str()].concat(), "");
    }
    match DO_BLOCK_CHANGES
        .iter()
        .find(|change| upper.contains(*change))
    {
        Some(change) => Err(format!(
            "a DO block contains `{change}`; move column changes out of DO blocks so the inventory can follow them"
        )),
        None => Ok(()),
    }
}

/// Names of the tables a statement creates with `CREATE TEMP TABLE` or `CREATE TEMPORARY TABLE`.
fn temporary_tables(upper: &str) -> Vec<String> {
    let words: Vec<&str> = upper.split_whitespace().collect();
    words
        .windows(4)
        .filter(|window| matches!(window, ["CREATE", "TEMP" | "TEMPORARY", "TABLE", _]))
        .filter_map(|window| window.get(3))
        .filter(|name| !matches!(**name, "IF"))
        .map(|name| (*name).to_owned())
        .collect()
}

/// Drops leading keywords in `keywords`, in any order, case-insensitively.
pub(super) fn strip_keywords(items: &mut Vec<String>, keywords: &[&str]) {
    while items.first().is_some_and(|word| {
        keywords
            .iter()
            .any(|keyword| word.eq_ignore_ascii_case(keyword))
    }) {
        items.remove(0);
    }
}

/// The last part of a possibly schema-qualified name; quoted names keep their case.
pub(super) fn identifier(name: &str) -> String {
    let last = name.rsplit('.').next().unwrap_or(name);
    let trimmed = last.trim_end_matches(['(', ')', ';']);
    if let Some(quoted) = trimmed
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    {
        return quoted.to_owned();
    }
    trimmed.to_lowercase()
}

/// Whitespace-separated words, with `(` and `)` as their own separators.
pub(super) fn words(text: &str) -> Vec<String> {
    text.replace(['(', ')'], " ")
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

/// The text inside the first balanced parentheses of `text`, which starts with `(`.
pub(super) fn parenthesized(text: &str) -> Option<&str> {
    let mut depth = 0_usize;
    for (index, character) in text.char_indices() {
        match character {
            '(' => depth += 1,
            ')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return text.get(1..index);
                }
            }
            _ => {}
        }
    }
    None
}

/// Splits `text` at `separator` outside parentheses and quotes.
pub(super) fn split_top_level(text: &str, separator: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut depth = 0_usize;
    let mut quote: Option<char> = None;
    for character in text.chars() {
        match (quote, character) {
            (Some(open), _) if character == open => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(character),
            (None, '(' | '[') => depth += 1,
            (None, ')' | ']') => depth = depth.saturating_sub(1),
            (None, _) if character == separator && depth == 0 => {
                parts.push(std::mem::take(&mut current));
                continue;
            }
            (None, _) => {}
        }
        current.push(character);
    }
    parts.push(current);
    parts
        .into_iter()
        .filter(|part| !part.trim().is_empty())
        .collect()
}

/// Splits `sql` into statements without comments and terminating semicolons, keeping quoted text and
/// dollar-quoted bodies.
#[must_use]
pub fn statements(sql: &str) -> Vec<String> {
    let mut statements = Vec::new();
    let mut current = String::new();
    let mut rest = sql;
    while let Some(character) = rest.chars().next() {
        if rest.starts_with("--") {
            rest = rest
                .find('\n')
                .and_then(|end| rest.get(end..))
                .unwrap_or_default();
            continue;
        }
        if rest.starts_with("/*") {
            rest = rest
                .find("*/")
                .and_then(|end| rest.get(end + 2..))
                .unwrap_or_default();
            current.push(' ');
            continue;
        }
        if let Some(length) = quoted_length(rest) {
            let (quoted, after) = rest.split_at(length);
            current.push_str(quoted);
            rest = after;
            continue;
        }
        rest = rest.get(character.len_utf8()..).unwrap_or_default();
        if character == ';' {
            statements.push(std::mem::take(&mut current));
            continue;
        }
        current.push(character);
    }
    statements.push(current);
    statements
        .into_iter()
        .map(|statement| statement.trim().to_owned())
        .filter(|statement| !statement.is_empty())
        .collect()
}

/// Length of the quoted string, quoted identifier or dollar-quoted body at the start of `text`.
fn quoted_length(text: &str) -> Option<usize> {
    let first = text.chars().next()?;
    if first == '\'' || first == '"' {
        let mut escaped_end = 1;
        loop {
            let close = text.get(escaped_end..)?.find(first)? + escaped_end;
            if text.get(close + 1..)?.starts_with(first) {
                escaped_end = close + 2;
                continue;
            }
            return Some(close + 1);
        }
    }
    if first != '$' {
        return None;
    }
    let tag_end = text.get(1..)?.find('$')? + 1;
    let tag = text.get(..=tag_end)?;
    if !tag
        .trim_matches('$')
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        return None;
    }
    let body = text.get(tag.len()..)?;
    let close = body.find(tag)?;
    Some(tag.len() + close + tag.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema(sql: &str) -> Result<Schema, SqlError> {
        let mut schema = Schema::new();
        apply(&mut schema, sql)?;
        Ok(schema)
    }

    fn columns(schema: &Schema, table: &str) -> Vec<String> {
        schema
            .get(table)
            .map(|columns| columns.iter().cloned().collect())
            .unwrap_or_default()
    }

    #[test]
    fn create_table_skips_table_constraints() -> Result<(), SqlError> {
        let schema = schema(
            "-- comment; with a semicolon\nCREATE TABLE IF NOT EXISTS public.items (\n  id UUID PRIMARY KEY,\n  owner_id TEXT NOT NULL CHECK (length(owner_id) > 0),\n  \"Name\" TEXT DEFAULT 'a, b',\n  PRIMARY KEY (id), CONSTRAINT c CHECK (id IS NOT NULL), UNIQUE (owner_id)\n);",
        )?;
        assert_eq!(columns(&schema, "items"), ["Name", "id", "owner_id"]);
        Ok(())
    }

    #[test]
    fn alter_table_adds_drops_and_renames_columns() -> Result<(), SqlError> {
        let schema = schema(
            "CREATE TABLE t (a INT, b INT);\nALTER TABLE t ADD COLUMN IF NOT EXISTS c TEXT, ADD d INT, ADD CONSTRAINT k CHECK (c <> ''), DROP COLUMN IF EXISTS a;\nALTER TABLE t RENAME COLUMN b TO e;\nALTER TABLE ONLY t VALIDATE CONSTRAINT k;\nALTER TABLE t RENAME TO u;",
        )?;
        assert!(!schema.contains_key("t"));
        assert_eq!(columns(&schema, "u"), ["c", "d", "e"]);
        Ok(())
    }

    #[test]
    fn drop_table_removes_the_table() -> Result<(), SqlError> {
        let schema = schema(
            "CREATE TABLE a (x INT); CREATE TABLE b (y INT); DROP TABLE IF EXISTS a, b CASCADE;",
        )?;
        assert!(schema.is_empty());
        Ok(())
    }

    #[test]
    fn function_bodies_and_do_blocks_without_column_changes_pass() -> Result<(), SqlError> {
        let schema = schema(
            "CREATE TABLE t (a INT);\nCREATE FUNCTION f() RETURNS trigger LANGUAGE plpgsql AS $$\nBEGIN\n  UPDATE t SET a = 1; RETURN NEW;\nEND;\n$$;\nDO $$\nBEGIN\n  ALTER TABLE t ADD CONSTRAINT k CHECK (a > 0) NOT VALID;\nEND\n$$;\nCREATE INDEX CONCURRENTLY IF NOT EXISTS i ON t (a);\nCOMMENT ON TABLE t IS 'x; y';\nSET lock_timeout = '5s';",
        )?;
        assert_eq!(columns(&schema, "t"), ["a"]);
        Ok(())
    }

    #[test]
    fn a_do_block_that_adds_a_column_fails() {
        let error = schema(
            "CREATE TABLE t (a INT);\nDO $body$ BEGIN ALTER TABLE t ADD COLUMN b INT; END $body$;",
        )
        .err()
        .map(|error| error.message);
        assert!(error.is_some_and(|message| message.contains("ADD COLUMN")));
    }

    #[test]
    fn an_unknown_statement_fails_with_its_name() {
        let error = schema("CREATE FOREIGN TABLE remote (id INT) SERVER s;").err();
        assert_eq!(
            error,
            Some(SqlError {
                statement: 1,
                message: "unsupported statement `CREATE FOREIGN TABLE`".to_owned()
            })
        );
    }

    #[test]
    fn altering_an_unknown_table_fails() {
        let error = schema("ALTER TABLE missing ADD COLUMN a INT;").err();
        assert!(error.is_some_and(|error| error.message.contains("unknown table missing")));
    }

    #[test]
    fn create_table_like_fails() {
        assert!(schema("CREATE TABLE a (x INT); CREATE TABLE b (LIKE a);").is_err());
    }

    #[test]
    fn renaming_a_missing_column_fails() {
        assert!(schema("CREATE TABLE t (a INT); ALTER TABLE t RENAME COLUMN b TO c;").is_err());
    }

    #[test]
    fn grants_for_a_restricted_login_leave_columns_alone() -> Result<(), SqlError> {
        let grants = schema(
            "CREATE TABLE t (a INT);
             DO $$ BEGIN
                 IF to_regrole('shop_app') IS NULL THEN RAISE EXCEPTION 'role shop_app is missing'; END IF;
                 EXECUTE format('GRANT CONNECT ON DATABASE %I TO shop_app', current_database());
             END $$;
             GRANT USAGE ON SCHEMA public TO shop_app;
             GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO shop_app;
             ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO shop_app;
             ALTER DEFAULT PRIVILEGES FOR ROLE shop_schema IN SCHEMA public REVOKE ALL ON SEQUENCES FROM shop_app;
             REVOKE UPDATE ON t FROM shop_app;
             GRANT UPDATE (a) ON t TO shop_app;",
        )?;
        assert_eq!(grants, schema("CREATE TABLE t (a INT);")?);
        Ok(())
    }

    #[test]
    fn row_security_policies_roles_and_function_settings_leave_columns_alone()
    -> Result<(), SqlError> {
        let applied = schema(
            "CREATE TABLE accounts (id UUID, tenant TEXT);\n\
             ALTER TABLE accounts ENABLE ROW LEVEL SECURITY;\n\
             ALTER TABLE accounts FORCE ROW LEVEL SECURITY;\n\
             ALTER TABLE accounts NO FORCE ROW LEVEL SECURITY;\n\
             ALTER TABLE accounts OWNER TO app_owner;\n\
             CREATE ROLE reporting NOLOGIN;\n\
             CREATE POLICY same_tenant ON accounts USING (tenant = current_setting('app.tenant'));\n\
             ALTER POLICY same_tenant ON accounts TO reporting;\n\
             DROP POLICY same_tenant ON accounts;\n\
             ALTER FUNCTION touch() SET search_path = pg_catalog;\n\
             CREATE CONSTRAINT TRIGGER balanced AFTER INSERT ON accounts DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION touch();",
        )?;
        assert_eq!(columns(&applied, "accounts"), ["id", "tenant"]);
        Ok(())
    }

    #[test]
    fn views_and_queries_with_common_table_expressions_are_not_tables() -> Result<(), SqlError> {
        let applied = schema(
            "CREATE TABLE readings (taken_at TIMESTAMPTZ, value INT);\n\
             CREATE MATERIALIZED VIEW hourly WITH (timescaledb.continuous) AS SELECT taken_at, avg(value) FROM readings GROUP BY 1;\n\
             ALTER VIEW hourly RENAME TO hourly_avg;\n\
             REFRESH MATERIALIZED VIEW hourly_avg;\n\
             WITH stale AS (DELETE FROM readings WHERE value < 0 RETURNING taken_at) SELECT count(*) FROM stale;",
        )?;
        assert_eq!(applied.keys().collect::<Vec<_>>(), ["readings"]);
        Ok(())
    }

    #[test]
    fn an_array_default_does_not_split_the_column_definition() -> Result<(), SqlError> {
        let applied = schema(
            "CREATE TABLE keys (id INT);\nALTER TABLE keys ADD COLUMN scopes TEXT[] NOT NULL DEFAULT ARRAY['read', 'write']::TEXT[], ADD COLUMN note TEXT;",
        )?;
        assert_eq!(columns(&applied, "keys"), ["id", "note", "scopes"]);
        Ok(())
    }

    #[test]
    fn temporary_tables_stay_out_of_the_schema() -> Result<(), SqlError> {
        let applied = schema(
            "CREATE TABLE orgs (id INT);\n\
             CREATE TEMP TABLE doomed ON COMMIT DROP AS SELECT id FROM orgs;\n\
             DO $$ BEGIN CREATE TEMPORARY TABLE guards ON COMMIT DROP AS SELECT 1; DROP TABLE guards; END $$;",
        )?;
        assert_eq!(applied.keys().collect::<Vec<_>>(), ["orgs"]);
        Ok(())
    }

    #[test]
    fn a_do_block_dropping_a_real_table_or_adding_a_column_still_fails() {
        assert!(schema("CREATE TABLE t (a INT); DO $$ BEGIN DROP TABLE t; END $$;").is_err());
        assert!(
            schema("CREATE TABLE t (a INT); DO $$ BEGIN EXECUTE format('ALTER TABLE %I ADD COLUMN b INT', 't'); END $$;")
                .is_err()
        );
    }
}
