use std::convert::Infallible;

use super::*;
use crate::start_postgres;

const SUBJECT: &str = "auth0|Erased-Person";
const USER_ID: &str = "0190f6a2-7c11-7d2e-9d52-3f4b5a697801";
const OTHER: &str = "auth0|kept-person";
const INVENTORY: &str = r#"
[processing]
controller = "Example"

[tables.accounts]
erasure = { delete = "DELETE FROM accounts" }

[tables.ledger]
erasure = { exempt = "the law requires invoices for ten years" }

[tables.unexplained]
erasure = { exempt = " " }
"#;
const SCHEMA: &str = "
    CREATE DOMAIN owner_ref AS uuid;
    CREATE TABLE accounts (id uuid PRIMARY KEY, subject text NOT NULL, digest bytea);
    CREATE TABLE ledger (id int, note text);
    CREATE TABLE hashes (subject_hash text NOT NULL);
    CREATE SCHEMA audit;
";

fn table(name: &str, rows: i64, matches: &[(&str, i64)]) -> ScannedTable {
    ScannedTable {
        schema: "public".to_owned(),
        name: name.to_owned(),
        rows,
        matches: matches
            .iter()
            .map(|(column, rows)| ((*column).to_owned(), *rows))
            .collect(),
    }
}

fn inventory() -> Result<ErasureInventory, toml::de::Error> {
    toml::from_str(INVENTORY)
}

#[test]
fn rows_left_in_a_table_without_a_reason_fail_by_name_and_count() -> Result<(), toml::de::Error> {
    let found = vec![
        table("accounts", 1, &[]),
        table("forgotten", 4, &[("payload", 2), ("owner", 1)]),
        table("ledger", 1, &[("note", 1)]),
        table("unexplained", 1, &[("note", 3)]),
    ];
    let error = inventory()?.judge(found).expect_err("the scan passed");
    let message = error.to_string();
    assert!(
        message.contains(
            "forgotten.payload in 2 row(s), forgotten.owner in 1 row(s), unexplained.note in 3 row(s)"
        ),
        "{message}"
    );
    assert!(!message.contains("ledger"), "{message}");
    Ok(())
}

#[test]
fn rows_in_an_exempt_table_come_back_with_the_reason() -> Result<(), Box<dyn Error>> {
    let kept = inventory()?.judge(vec![table("ledger", 1, &[("note", 1)])])?;
    assert_eq!(
        kept,
        [KeptSubjectRows {
            rows: SubjectRows {
                table: "ledger".to_owned(),
                column: "note".to_owned(),
                rows: 1,
            },
            reason: "the law requires invoices for ten years".to_owned(),
        }]
    );
    Ok(())
}

#[test]
fn a_table_to_erase_needs_a_row_before_the_erasure() -> Result<(), toml::de::Error> {
    let found = [
        table("accounts", 0, &[]),
        table("ledger", 0, &[]),
        table("forgotten", 0, &[]),
    ];
    assert_eq!(inventory()?.unseeded(&found), ["accounts"]);
    Ok(())
}

#[test]
fn a_short_identifier_is_refused() {
    for identifier in ["", "user-1", "        x"] {
        assert!(matches!(
            needles(&[identifier]),
            Err(SubjectErasureError::ShortIdentifier)
        ));
    }
}

struct Database {
    pool: PgPool,
    inventory: tempfile::NamedTempFile,
    _container: crate::PostgresTestContainer,
}

/// The base schema with one erased and one other account, plus `planted`.
async fn database(planted: &str) -> Result<Database, Box<dyn Error>> {
    let container = start_postgres().await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    let seed = format!(
        "{SCHEMA}
         INSERT INTO accounts VALUES ('{USER_ID}', '{SUBJECT}', '{SUBJECT}'::bytea);
         INSERT INTO accounts VALUES (gen_random_uuid(), '{OTHER}', NULL);
         INSERT INTO ledger VALUES (1, 'invoice for {SUBJECT}');
         INSERT INTO hashes VALUES (encode(sha256('{SUBJECT}'::bytea), 'hex'));
         {planted}"
    );
    sqlx::raw_sql(AssertSqlSafe(seed)).execute(&pool).await?;
    let inventory = tempfile::NamedTempFile::new()?;
    fs::write(inventory.path(), INVENTORY)?;
    Ok(Database {
        pool,
        inventory,
        _container: container,
    })
}

async fn check(database: &Database) -> Result<Vec<KeptSubjectRows>, SubjectErasureError> {
    let seeded = SeededSubject {
        subject: SUBJECT,
        user_ids: &[USER_ID],
    };
    check_subject_erased(
        &database.pool,
        database.inventory.path(),
        seeded,
        || async {
            sqlx::query("DELETE FROM accounts WHERE subject = $1")
                .bind(SUBJECT)
                .execute(&database.pool)
                .await
                .map(drop)
        },
    )
    .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_complete_erasure_passes_and_reports_the_exempt_row() -> Result<(), Box<dyn Error>> {
    let kept = check(&database("").await?).await?;
    let tables: Vec<&str> = kept.iter().map(|kept| kept.rows.table.as_str()).collect();
    assert_eq!(tables, ["ledger"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn every_column_kind_of_a_forgotten_table_is_searched() -> Result<(), Box<dyn Error>> {
    let cases = [
        ("uuid", format!("'{USER_ID}'")),
        ("owner_ref", format!("'{USER_ID}'")),
        ("varchar(200)", format!("upper('mail from {SUBJECT}')")),
        (
            "jsonb",
            format!("'{{\"actor\": {{\"sub\": \"{SUBJECT}\"}}}}'"),
        ),
        ("json", format!("'[{{\"ownerId\": \"{USER_ID}\"}}]'")),
        ("text[]", format!("ARRAY['x', '{SUBJECT}']")),
        ("uuid[]", format!("ARRAY['{USER_ID}'::uuid]")),
    ];
    let mut planted = String::new();
    let mut expected = Vec::new();
    for (index, (kind, value)) in cases.iter().enumerate() {
        write!(
            planted,
            "CREATE TABLE audit.\"forgotten {index}\" (\"The Value\" {kind});
             INSERT INTO audit.\"forgotten {index}\" VALUES ({value}), (NULL);"
        )?;
        expected.push(SubjectRows {
            table: format!("audit.forgotten {index}"),
            column: "The Value".to_owned(),
            rows: 1,
        });
    }
    let error = check(&database(&planted).await?)
        .await
        .expect_err("the scan missed the forgotten tables");
    assert!(!error.to_string().contains(SUBJECT));
    let SubjectErasureError::Remaining(remaining) = error else {
        return Err(error.into());
    };
    assert_eq!(remaining, expected);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_identifier_no_table_holds_fails() -> Result<(), Box<dyn Error>> {
    let database = database("").await?;
    let seeded = SeededSubject {
        subject: SUBJECT,
        user_ids: &["0190f6a2-0000-7000-8000-000000000000"],
    };
    let checked = check_subject_erased(
        &database.pool,
        database.inventory.path(),
        seeded,
        || async { Ok::<(), Infallible>(()) },
    )
    .await;
    assert!(matches!(
        checked,
        Err(SubjectErasureError::UnknownIdentifier("user ids"))
    ));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn rows_hidden_by_row_security_fail_the_scan() -> Result<(), Box<dyn Error>> {
    let database = database(
        "CREATE TABLE hidden (subject text);
         ALTER TABLE hidden ENABLE ROW LEVEL SECURITY;",
    )
    .await?;
    let mut connection = database.pool.acquire().await?;
    sqlx::raw_sql("SET ROLE pg_read_all_data")
        .execute(&mut *connection)
        .await?;
    drop(connection);
    assert!(matches!(
        check(&database).await,
        Err(SubjectErasureError::Database(_))
    ));
    Ok(())
}
