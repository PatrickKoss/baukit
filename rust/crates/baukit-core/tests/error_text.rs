//! What a log says about an error chain: every message once, and a database error by its SQLSTATE.

use std::error::Error;

use baukit_core::error_text::{
    database_cause, database_error_without_values, error_without_values, into_sqlx_error,
};
use baukit_test::PostgresTestOptions;
use sqlx::postgres::PgConnectOptions;

const VALUE: &str = "marker@example.invalid";

#[derive(Debug, thiserror::Error)]
#[error("the profile store failed: {0}")]
struct StoreError(#[source] sqlx::Error);

#[derive(Debug, thiserror::Error)]
#[error("saving the profile failed")]
struct ServiceError(#[source] StoreError);

#[derive(Debug, thiserror::Error)]
#[error("the {0} is gone")]
struct Gone(&'static str);

#[derive(Debug, thiserror::Error)]
#[error("reading failed: {0}")]
struct Repeats(#[source] Gone);

#[test]
fn a_message_that_repeats_its_source_shows_it_once() {
    assert_eq!(
        error_without_values(&Repeats(Gone("file"))),
        "reading failed: the file is gone"
    );
    assert_eq!(database_cause(&Repeats(Gone("file"))), None);
}

#[test]
fn a_value_that_sqlx_could_not_decode_stays_out_of_every_message() {
    let error = ServiceError(StoreError(sqlx::Error::Decode(VALUE.into())));
    assert!(error.0.to_string().contains(VALUE));

    let text = error_without_values(&error);

    assert_eq!(
        text,
        "saving the profile failed: the profile store failed: \
         the database client rejected a query or a row"
    );
}

#[test]
fn an_error_in_a_sqlx_error_keeps_its_cause_and_shows_no_value() {
    let rejected = || StoreError(baukit_test::rejected_value_error(VALUE));
    assert!(rejected().to_string().contains(VALUE));

    let carried = into_sqlx_error(ServiceError(rejected()));

    let cause = "saving the profile failed: the profile store failed: SQLSTATE 22P02";
    assert_eq!(database_error_without_values(&carried), cause);
    assert!(!format!("{carried} {carried:?}").contains(VALUE));
    assert_eq!(
        error_without_values(&StoreError(carried)),
        format!("the profile store failed: {cause}")
    );
    assert!(matches!(
        into_sqlx_error(sqlx::Error::PoolTimedOut),
        sqlx::Error::PoolTimedOut
    ));
    let of_sqlx = sqlx::Error::AnyDriverError(VALUE.into());
    assert!(!database_error_without_values(&of_sqlx).contains(VALUE));
}

#[test]
fn a_lost_connection_keeps_its_reason() {
    let refused = sqlx::Error::Io(std::io::Error::other("connection refused"));
    let reason = refused.to_string();
    assert_eq!(
        error_without_values(&StoreError(refused)),
        format!("the profile store failed: {reason}")
    );
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_rejected_row_is_named_by_sqlstate_table_and_constraint() -> Result<(), Box<dyn Error>> {
    let database = PostgresTestOptions::new().start().await?;
    let pool = sqlx::PgPool::connect(database.connection_url()).await?;
    sqlx::raw_sql(
        "CREATE TABLE people (email TEXT CONSTRAINT one_per_email UNIQUE, age INT CHECK (age > 0))",
    )
    .execute(&pool)
    .await?;
    for (statement, expected) in [
        (
            "INSERT INTO people (email) VALUES ($1), ($1)",
            "SQLSTATE 23505, table people, constraint one_per_email",
        ),
        (
            "INSERT INTO people VALUES ($1, -1)",
            "SQLSTATE 23514, table people, constraint people_age_check",
        ),
        ("SELECT $1::text::uuid", "SQLSTATE 22P02"),
        (
            "SELECT $1 FROM missing",
            "SQLSTATE 42P01: relation \"missing\" does not exist",
        ),
    ] {
        let error = sqlx::query(statement)
            .bind(VALUE)
            .execute(&pool)
            .await
            .err()
            .ok_or(statement)?;
        assert_eq!(database_error_without_values(&error), expected);
        let error = ServiceError(StoreError(error));
        assert_eq!(database_cause(&error).as_deref(), Some(expected));
        assert_eq!(
            error_without_values(&error),
            format!("saving the profile failed: the profile store failed: {expected}")
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_refused_connect_names_the_role_or_the_database() -> Result<(), Box<dyn Error>> {
    let database = PostgresTestOptions::new().start().await?;
    let options: PgConnectOptions = database.connection_url().parse()?;
    for (refused, code, name) in [
        (
            options.clone().username("nobody").password("wrong"),
            "SQLSTATE 28P01: ",
            "\"nobody\"",
        ),
        (
            options.database("missing"),
            "SQLSTATE 3D000: ",
            "\"missing\"",
        ),
    ] {
        let error = sqlx::PgPool::connect_with(refused)
            .await
            .err()
            .ok_or(code)?;
        let text = database_error_without_values(&error);
        assert!(text.starts_with(code) && text.contains(name), "{text}");
    }
    Ok(())
}
