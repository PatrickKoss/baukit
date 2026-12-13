use baukit_jobs::{StoreError, database_error_without_values};
use baukit_test::PostgresTestOptions;
use sqlx::PgPool;

const SUBJECT: &str = "person@example.invalid";

#[test]
fn a_value_the_client_or_the_store_rejects_stays_out_of_the_text() {
    let rejected = sqlx::Error::Decode(SUBJECT.into());
    assert!(rejected.to_string().contains(SUBJECT));
    assert!(!database_error_without_values(&rejected).contains(SUBJECT));
    for error in [
        StoreError::InvalidInput(SUBJECT.to_owned()),
        StoreError::InvalidData(SUBJECT.to_owned()),
        StoreError::Database(rejected),
    ] {
        assert!(!error.without_values().contains(SUBJECT));
    }
    assert_eq!(
        database_error_without_values(&sqlx::Error::PoolTimedOut),
        sqlx::Error::PoolTimedOut.to_string()
    );
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_error_of_postgres_names_the_cause_and_no_value()
-> Result<(), Box<dyn std::error::Error>> {
    let database = PostgresTestOptions::new().start().await?;
    let pool = PgPool::connect(database.connection_url()).await?;
    sqlx::raw_sql("CREATE TABLE people (email TEXT CONSTRAINT one_per_email UNIQUE)")
        .execute(&pool)
        .await?;
    for (statement, text) in [
        ("SELECT $1::text::uuid", "SQLSTATE 22P02"),
        (
            "INSERT INTO people VALUES ($1), ($1)",
            "SQLSTATE 23505, constraint one_per_email",
        ),
        (
            "SELECT $1 FROM missing",
            "SQLSTATE 42P01: relation \"missing\" does not exist",
        ),
    ] {
        let error = sqlx::query(statement)
            .bind(SUBJECT)
            .execute(&pool)
            .await
            .err()
            .ok_or(statement)?;
        assert_eq!(database_error_without_values(&error), text);
    }
    Ok(())
}
