//! What a failure of the PostgreSQL token store tells the log and the caller.

use std::{
    error::Error,
    io::Write,
    sync::{Arc, Mutex, PoisonError},
};

use baukit_auth::{
    ApiTokenService, ApiTokenStore as _, ApiTokenVerifier, IdentityVerifier, NewApiToken,
    PostgresApiTokenStore, Principal, VerificationError,
};
use baukit_core::error_text::error_without_values;
use jiff::{SignedDuration, Timestamp};
use sqlx::PgPool;
use uuid::Uuid;

use crate::merged::migrations;

struct NoFallback;

impl IdentityVerifier for NoFallback {
    async fn verify(&self, _: &str) -> Result<Principal, VerificationError> {
        Err(VerificationError::InvalidSignature)
    }
}

#[derive(Clone, Default)]
struct Lines(Arc<Mutex<Vec<u8>>>);

impl Lines {
    fn text(&self) -> String {
        let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

impl Write for Lines {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn request() -> NewApiToken {
    NewApiToken::new(
        "Automation",
        ["records:read"],
        Timestamp::now() + SignedDuration::from_hours(1),
    )
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_unique_violation_keeps_its_source_and_shows_no_value() -> Result<(), Box<dyn Error>> {
    let migrations = migrations().map_err(|error| error.to_string())?;
    let database = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPool::connect(database.connection_url()).await?;
    let store = Arc::new(PostgresApiTokenStore::new(pool.clone()));
    let (prepared, _) =
        ApiTokenService::new(Arc::clone(&store)).prepare(Uuid::now_v7(), request())?;
    let record = prepared.into_record();
    store.create(record.clone()).await?;

    let error = store
        .create(record.clone())
        .await
        .err()
        .ok_or("the id is taken")?;

    let source = error
        .source()
        .and_then(|source| source.downcast_ref::<sqlx::Error>())
        .ok_or("no sqlx error")?;
    let marker = record.id.to_string();
    assert!(format!("{source:?}").contains(&marker), "{source:?}");
    for shown in [
        error.to_string(),
        format!("{error:?}"),
        error_without_values(&error),
    ] {
        assert!(!shown.contains(&marker), "{shown}");
    }
    assert_eq!(error.to_string(), "API token store failed");
    let cause = "SQLSTATE 23505, table api_tokens, constraint";
    assert!(error_without_values(&error).contains(cause), "{error:?}");
    assert!(format!("{error:?}").contains(cause), "{error:?}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_broken_token_store_writes_one_line_with_the_sqlstate() -> Result<(), Box<dyn Error>> {
    let migrations = migrations().map_err(|error| error.to_string())?;
    let database = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPool::connect(database.connection_url()).await?;
    let tokens = ApiTokenService::new(Arc::new(PostgresApiTokenStore::new(pool.clone())));
    let issued = tokens.issue(Uuid::now_v7(), request()).await?;
    let verifier = ApiTokenVerifier::new(tokens, NoFallback);
    sqlx::raw_sql("ALTER TABLE api_tokens RENAME TO moved_tokens")
        .execute(&pool)
        .await?;
    let lines = Lines::default();
    let writer = lines.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = baukit_test::capture_default(subscriber);

    let refused = verifier.verify(&issued.secret).await;

    assert!(matches!(refused, Err(VerificationError::Unavailable)));
    let text = lines.text();
    assert_eq!(text.matches("ERROR").count(), 1, "{text}");
    assert!(text.contains("SQLSTATE 42P01"), "{text}");
    assert!(!text.contains(&issued.secret), "{text}");
    Ok(())
}
