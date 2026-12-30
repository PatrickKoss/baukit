use baukit_core::error_text::error_without_values;
use baukit_jobs::{
    JobError, RunnerError, StoreError, database_error_without_values, is_database_outage,
};
use baukit_test::{
    PostgresTestOptions, TraceCapture, assert_failure_logged_once, rejected_value_error,
};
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

#[test]
fn the_text_of_a_store_error_names_the_cause_and_no_value() {
    let error = StoreError::Database(baukit_test::rejected_value_error(SUBJECT));
    assert_eq!(
        error.to_string(),
        "PostgreSQL job store operation failed: SQLSTATE 22P02"
    );
    assert_eq!(error_without_values(&error), error.to_string());
    let error = RunnerError::from(error);
    assert_eq!(
        error.to_string(),
        "PostgreSQL job store operation failed: SQLSTATE 22P02"
    );
}

#[test]
fn a_transaction_that_borrowed_code_ended_has_its_own_text() {
    let ended = sqlx::Error::Protocol(baukit_core::savepoint::TRANSACTION_ENDED.to_owned());
    let text = database_error_without_values(&ended);
    assert!(
        text.contains(baukit_core::savepoint::TRANSACTION_ENDED),
        "{text}"
    );
    let other = sqlx::Error::Protocol(SUBJECT.to_owned());
    assert_ne!(database_error_without_values(&other), text);
    assert!(!database_error_without_values(&other).contains(SUBJECT));
}

#[test]
fn a_lost_or_full_connection_is_an_outage_and_a_rejected_value_is_none() {
    use baukit_core::error_text::{into_sqlx_error, sqlx_error_without_values};

    let refused = || sqlx::Error::Io(std::io::ErrorKind::ConnectionRefused.into());
    for error in [
        refused(),
        sqlx::Error::PoolTimedOut,
        sqlx::Error::PoolClosed,
    ] {
        assert!(is_database_outage(&error), "{error}");
        assert!(is_database_outage(&sqlx_error_without_values(error)));
    }
    assert!(!is_database_outage(&sqlx::Error::RowNotFound));
    let carried = into_sqlx_error(StoreError::Database(refused()));
    assert!(is_database_outage(&sqlx_error_without_values(carried)));
    assert!(is_database_outage(&into_sqlx_error(RunnerError::from(
        StoreError::Database(sqlx::Error::PoolTimedOut)
    ))));
    assert!(!is_database_outage(&into_sqlx_error(RunnerError::from(
        StoreError::Database(sqlx::Error::RowNotFound)
    ))));
    assert!(StoreError::Database(refused()).is_database_outage());
    assert!(!StoreError::Database(sqlx::Error::RowNotFound).is_database_outage());
    assert!(!StoreError::InvalidInput(SUBJECT.to_owned()).is_database_outage());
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
            "SQLSTATE 23505, table people, constraint one_per_email",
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

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_statement_over_its_timeout_is_no_outage() -> Result<(), Box<dyn std::error::Error>> {
    let database = PostgresTestOptions::new().start().await?;
    let pool = PgPool::connect(database.connection_url()).await?;
    for (script, sqlstate, outage) in [
        (
            "BEGIN; SET LOCAL statement_timeout = '50ms'; SELECT pg_sleep(30)",
            "SQLSTATE 57014",
            false,
        ),
        (
            "DO $$ BEGIN RAISE SQLSTATE '57P03'; END $$",
            "SQLSTATE 57P03",
            true,
        ),
    ] {
        let mut connection = pool.acquire().await?.detach();
        let error = sqlx::raw_sql(script)
            .execute(&mut connection)
            .await
            .err()
            .ok_or(script)?;
        assert_eq!(database_error_without_values(&error), sqlstate);
        assert_eq!(is_database_outage(&error), outage, "{sqlstate}");
        let error = baukit_core::error_text::sqlx_error_without_values(error);
        assert_eq!(is_database_outage(&error), outage, "{sqlstate}");
    }
    Ok(())
}

#[tokio::test]
async fn the_text_of_a_panic_stays_out_of_a_failed_task() {
    let failed = || async {
        tokio::spawn(async { panic!("{SUBJECT}") })
            .await
            .expect_err("the task panics")
    };
    assert_eq!(
        StoreError::Task(failed().await).to_string(),
        "job store task panicked"
    );
    assert_eq!(
        RunnerError::Task(failed().await).to_string(),
        "worker task panicked"
    );
}

#[test]
fn a_job_error_logs_its_cause_once_and_no_value() {
    let capture = TraceCapture::install();
    let error = StoreError::Database(rejected_value_error(SUBJECT));

    let failed = JobError::retryable("next_slot_not_enqueued").log_cause(&error);

    assert_eq!(failed.to_string(), "next_slot_not_enqueued");
    assert!(failed.is_retryable());
    assert_failure_logged_once(&capture, SUBJECT);
    let line = capture.log_line("cause of a job error").expect("a line");
    assert!(line.to_string().contains("next_slot_not_enqueued"));
}

#[derive(Debug, thiserror::Error)]
#[error("stored answer: {0}")]
struct Unreadable(#[from] serde_json::Error);

#[test]
fn json_that_does_not_parse_logs_the_kind_and_the_position_and_no_value() {
    let number = |text: &str| {
        serde_json::from_str::<Vec<u32>>(text).expect_err("the text holds no list of numbers")
    };
    let wrong_type = number("[1,\n \"person@example.invalid\"]");
    assert!(wrong_type.to_string().contains(SUBJECT));
    for (error, text) in [
        (
            wrong_type,
            "JSON data does not match the expected type at line 2 column",
        ),
        (number("[1 2]"), "invalid JSON syntax at line 1 column 4"),
        (number("[1"), "JSON ended too early at line 1 column 2"),
    ] {
        let capture = TraceCapture::install();
        let failed = JobError::permanent("invalid_payload").log_cause(&Unreadable(error));
        assert!(!failed.is_retryable());
        let lines = capture.log_lines();
        assert_eq!(lines.len(), 1, "{lines:#?}");
        let line = lines[0].to_string();
        assert!(line.contains(text), "{line}");
        assert!(!line.contains(SUBJECT), "{line}");
    }
}

#[test]
fn a_job_error_that_is_no_code_stays_out_of_the_log_of_its_cause() {
    let capture = TraceCapture::install();
    drop(JobError::retryable(SUBJECT).log_cause(&sqlx::Error::PoolClosed));
    let lines = capture.log_lines();
    assert_eq!(lines.len(), 1);
    assert!(!lines[0].to_string().contains(SUBJECT), "{lines:#?}");
}
