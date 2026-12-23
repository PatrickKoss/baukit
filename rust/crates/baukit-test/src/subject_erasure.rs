use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt::{self, Write as _},
    fs,
    future::Future,
    io,
    path::{Path, PathBuf},
};

use serde::Deserialize;
use sqlx::{AssertSqlSafe, PgPool, Row as _};

const MIN_IDENTIFIER_BYTES: usize = 8;

/// `typcategory` `S` is every string type, `A` every array and `C` every composite. The base type
/// of a domain decides for the rest.
const SEARCHED_COLUMNS: &str = "
    SELECT namespace.nspname AS schema_name, table_row.relname AS table_name,
           array_agg(column_row.attname::text ORDER BY column_row.attnum)
               FILTER (WHERE type_row.typcategory IN ('S', 'A', 'C')
                   OR COALESCE(base_type.typname, type_row.typname)
                       IN ('uuid', 'json', 'jsonb', 'xml', 'hstore')) AS column_names
    FROM pg_class AS table_row
    JOIN pg_namespace AS namespace ON namespace.oid = table_row.relnamespace
    JOIN pg_attribute AS column_row
        ON column_row.attrelid = table_row.oid AND column_row.attnum > 0
        AND NOT column_row.attisdropped
    JOIN pg_type AS type_row ON type_row.oid = column_row.atttypid
    LEFT JOIN pg_type AS base_type ON base_type.oid = type_row.typbasetype
    WHERE table_row.relkind IN ('r', 'p') AND NOT table_row.relispartition
        AND namespace.nspname <> 'information_schema' AND namespace.nspname NOT LIKE 'pg\\_%'
    GROUP BY namespace.nspname, table_row.relname
    ORDER BY namespace.nspname, table_row.relname";

/// The account [`check_subject_erased`] looks for, after the product created its rows.
#[derive(Clone, Copy)]
pub struct SeededSubject<'a> {
    /// The identity provider's subject.
    pub subject: &'a str,
    /// Every other id the product stores for the account: the internal user id and any owner id
    /// it derives from the subject.
    pub user_ids: &'a [&'a str],
}

impl fmt::Debug for SeededSubject<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SeededSubject")
            .finish_non_exhaustive()
    }
}

/// Rows of one column that hold the subject or one of the user ids.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubjectRows {
    /// Table name, with its schema unless that is `public`.
    pub table: String,
    /// Column that holds the identifier, whole or inside a longer value.
    pub column: String,
    /// Number of rows.
    pub rows: i64,
}

impl fmt::Display for SubjectRows {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}.{} in {} row(s)",
            self.table, self.column, self.rows
        )
    }
}

/// Rows that still name the erased account in a table the data inventory exempts from erasure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeptSubjectRows {
    /// Where the rows are.
    pub rows: SubjectRows,
    /// The inventory's `erasure = { exempt = "..." }` text.
    pub reason: String,
}

/// Failure of [`check_subject_erased`]. No message holds an identifier.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SubjectErasureError {
    /// The data inventory is not readable.
    #[error("could not read the data inventory {}: {source}", path.display())]
    ReadInventory {
        /// The path the caller gave.
        path: PathBuf,
        /// Reason from the file system.
        source: io::Error,
    },
    /// The data inventory is not valid.
    #[error("the data inventory {} is invalid: {source}", path.display())]
    ParseInventory {
        /// The path the caller gave.
        path: PathBuf,
        /// Reason from the TOML parser.
        source: toml::de::Error,
    },
    /// An identifier is so short that unrelated values would contain it.
    #[error(
        "a seeded identifier is shorter than {MIN_IDENTIFIER_BYTES} bytes, so it would match unrelated values"
    )]
    ShortIdentifier,
    /// PostgreSQL rejected a query of the scan.
    #[error("could not scan the database for the seeded subject: {0}")]
    Database(#[from] sqlx::Error),
    /// No table holds the subject, or none holds one of the user ids, before the erasure.
    #[error(
        "no table holds the {0} before the erasure, so the scan afterwards would prove nothing"
    )]
    UnknownIdentifier(&'static str),
    /// Tables the inventory erases had no row, so nothing shows that the erasure reaches them.
    #[error("the data inventory erases these tables, and the test seeded no row in them: {}", .0.join(", "))]
    Unseeded(Vec<String>),
    /// The product's erasure failed.
    #[error("the erasure failed: {0}")]
    Erasure(#[source] Box<dyn Error + Send + Sync>),
    /// Rows still name the erased account.
    #[error("after the erasure, the subject or user id is still in {}; erase the rows, or give the table `erasure = {{ exempt = \"reason\" }}` in the data inventory", listed(.0))]
    Remaining(Vec<SubjectRows>),
}

fn listed(rows: &[SubjectRows]) -> String {
    let rows: Vec<String> = rows.iter().map(ToString::to_string).collect();
    rows.join(", ")
}

/// Runs `erase` and searches every column of every table for the erased account.
///
/// The search covers string, uuid, json and jsonb columns, their arrays and composites, and finds
/// an identifier inside a longer value. It ignores case. Hashes of an identifier do not match, and
/// neither do `bytea` columns. Each table costs one query.
///
/// `inventory` is the product's `data-inventory.toml`. A table with `erasure = { exempt = ".." }`
/// may keep the identifier, and the result lists those rows with the reason. Every other table has
/// to be clean, also one the inventory does not name. A table with `erasure = { delete = ".." }`
/// must hold a row before `erase` runs, so seed each of them first.
///
/// `pool` logs in as the owner of the tables. The scan reads every table, also `_sqlx_migrations`,
/// which the login of the API may not read. `erase` runs with that login of the API, as in
/// production.
///
/// `erase` returns when the whole erasure is over, including the jobs it enqueues.
///
/// # Errors
///
/// Returns [`SubjectErasureError`] when the inventory is unreadable, an identifier is too short or
/// in no table, a table to erase has no row, the database or `erase` fails, or a row still names
/// the account. The message names tables, columns and row counts, never the value. A role that row
/// security applies to gets a database error instead of a partial result.
pub async fn check_subject_erased<E, F>(
    pool: &PgPool,
    inventory: impl AsRef<Path>,
    seeded: SeededSubject<'_>,
    erase: impl FnOnce() -> F,
) -> Result<Vec<KeptSubjectRows>, SubjectErasureError>
where
    E: Into<Box<dyn Error + Send + Sync>>,
    F: Future<Output = Result<(), E>>,
{
    let inventory = ErasureInventory::read(inventory.as_ref())?;
    let subject = needles(&[seeded.subject])?;
    let user_ids = needles(seeded.user_ids)?;
    for (name, searched) in [("subject", &subject), ("user ids", &user_ids)] {
        let found = scan(pool, searched).await?;
        let unseeded = inventory.unseeded(&found);
        if !unseeded.is_empty() {
            return Err(SubjectErasureError::Unseeded(unseeded));
        }
        if !searched.is_empty() && found.iter().all(|table| table.matches.is_empty()) {
            return Err(SubjectErasureError::UnknownIdentifier(name));
        }
    }
    erase()
        .await
        .map_err(|error| SubjectErasureError::Erasure(error.into()))?;
    let found = scan(pool, &[subject, user_ids].concat()).await?;
    inventory.judge(found)
}

/// Panics unless [`check_subject_erased`] passes, and returns the rows exempt tables keep.
///
/// `pool` logs in as the owner of the tables, because the scan reads every table.
pub async fn assert_subject_erased<E, F>(
    pool: &PgPool,
    inventory: impl AsRef<Path>,
    seeded: SeededSubject<'_>,
    erase: impl FnOnce() -> F,
) -> Vec<KeptSubjectRows>
where
    E: Into<Box<dyn Error + Send + Sync>>,
    F: Future<Output = Result<(), E>>,
{
    match check_subject_erased(pool, inventory, seeded, erase).await {
        Ok(kept) => kept,
        Err(error) => panic!("{error}"),
    }
}

#[derive(Debug, Default, Deserialize)]
struct ErasureInventory {
    #[serde(default)]
    tables: BTreeMap<String, InventoryTable>,
}

#[derive(Debug, Deserialize)]
struct InventoryTable {
    erasure: Option<InventoryErasure>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum InventoryErasure {
    Delete(serde::de::IgnoredAny),
    Exempt(String),
}

impl ErasureInventory {
    fn read(path: &Path) -> Result<Self, SubjectErasureError> {
        let source =
            fs::read_to_string(path).map_err(|source| SubjectErasureError::ReadInventory {
                path: path.to_owned(),
                source,
            })?;
        toml::from_str(&source).map_err(|source| SubjectErasureError::ParseInventory {
            path: path.to_owned(),
            source,
        })
    }

    fn erasure(&self, table: &str) -> Option<&InventoryErasure> {
        self.tables.get(table)?.erasure.as_ref()
    }

    fn unseeded(&self, found: &[ScannedTable]) -> Vec<String> {
        found
            .iter()
            .filter(|table| table.rows == 0)
            .filter(|table| matches!(self.erasure(&table.name), Some(InventoryErasure::Delete(_))))
            .map(ScannedTable::label)
            .collect()
    }

    fn judge(&self, found: Vec<ScannedTable>) -> Result<Vec<KeptSubjectRows>, SubjectErasureError> {
        let mut kept = Vec::new();
        let mut remaining = Vec::new();
        for table in found {
            let label = table.label();
            let reason = match self.erasure(&table.name) {
                Some(InventoryErasure::Exempt(reason)) if !reason.trim().is_empty() => Some(reason),
                _ => None,
            };
            for (column, rows) in table.matches {
                let rows = SubjectRows {
                    table: label.clone(),
                    column,
                    rows,
                };
                match reason {
                    Some(reason) => kept.push(KeptSubjectRows {
                        rows,
                        reason: reason.clone(),
                    }),
                    None => remaining.push(rows),
                }
            }
        }
        if remaining.is_empty() {
            Ok(kept)
        } else {
            Err(SubjectErasureError::Remaining(remaining))
        }
    }
}

#[derive(Debug)]
struct ScannedTable {
    schema: String,
    name: String,
    rows: i64,
    matches: Vec<(String, i64)>,
}

impl ScannedTable {
    fn label(&self) -> String {
        if self.schema == "public" {
            self.name.clone()
        } else {
            format!("{}.{}", self.schema, self.name)
        }
    }
}

/// Lower-case search texts. JSON and array output escapes quotes and backslashes, so an identifier
/// with one is searched in both spellings.
fn needles(identifiers: &[&str]) -> Result<Vec<String>, SubjectErasureError> {
    let mut needles = BTreeSet::new();
    for identifier in identifiers {
        if identifier.trim().len() < MIN_IDENTIFIER_BYTES {
            return Err(SubjectErasureError::ShortIdentifier);
        }
        let plain = identifier.to_lowercase();
        needles.insert(plain.replace('\\', "\\\\").replace('"', "\\\""));
        needles.insert(plain);
    }
    Ok(needles.into_iter().collect())
}

async fn scan(pool: &PgPool, needles: &[String]) -> Result<Vec<ScannedTable>, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::raw_sql("SET TRANSACTION READ ONLY; SET LOCAL row_security = off")
        .execute(&mut *transaction)
        .await?;
    let catalog: Vec<(String, String, Option<Vec<String>>)> = sqlx::query_as(SEARCHED_COLUMNS)
        .fetch_all(&mut *transaction)
        .await?;
    let mut tables = Vec::with_capacity(catalog.len());
    for (schema, name, columns) in catalog {
        let columns = columns.unwrap_or_default();
        let counts = sqlx::query(AssertSqlSafe(count_sql(&schema, &name, &columns)))
            .bind(needles)
            .fetch_one(&mut *transaction)
            .await?;
        let mut matches = Vec::new();
        for (index, column) in columns.into_iter().enumerate() {
            let rows: i64 = counts.try_get(index + 1)?;
            if rows > 0 {
                matches.push((column, rows));
            }
        }
        tables.push(ScannedTable {
            rows: counts.try_get(0)?,
            schema,
            name,
            matches,
        });
    }
    transaction.rollback().await?;
    Ok(tables)
}

fn count_sql(schema: &str, table: &str, columns: &[String]) -> String {
    let mut sql = "SELECT count(*)".to_owned();
    for column in columns {
        let _ = write!(
            sql,
            ", count(*) FILTER (WHERE EXISTS (SELECT 1 FROM unnest($1::text[]) AS needle \
             WHERE strpos(lower(searched.{}::text), needle) > 0))",
            quoted(column)
        );
    }
    let _ = write!(
        sql,
        " FROM {}.{} AS searched WHERE $1::text[] IS NOT NULL",
        quoted(schema),
        quoted(table)
    );
    sql
}

fn quoted(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

#[cfg(test)]
mod tests;
