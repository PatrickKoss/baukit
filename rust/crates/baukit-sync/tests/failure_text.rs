#![cfg(test)]

use std::error::Error;

use baukit_sync::{
    current_revision, current_revision_for_update, ensure_owner, next_revision,
    purge::purge_horizon,
};
use baukit_telemetry::testing::TraceCapture;

use crate::postgres::{fixture, owner};

const VALUE: &str = "a private note";
const REFUSED_WRITES: &str = "
    CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN RAISE EXCEPTION 'invalid input: a private note' USING ERRCODE = '22P02'; END $$;
    CREATE TRIGGER refuse BEFORE INSERT OR UPDATE ON sync_revisions
        FOR EACH ROW EXECUTE FUNCTION refuse();";
const UNREADABLE_ROWS: &str = "
    CREATE TABLE stored AS SELECT owner_id, 'a private note'::text AS revision FROM sync_revisions;
    DROP TABLE sync_revisions, sync_purge_horizons CASCADE;
    CREATE VIEW sync_revisions AS
        SELECT owner_id, revision::bigint AS last_revision FROM stored;
    CREATE VIEW sync_purge_horizons AS
        SELECT owner_id, revision::bigint AS horizon_revision FROM stored;";

macro_rules! assert_failure_without_value {
    ($pool:expr, $owner:expr, $call:path) => {{
        let mut transaction = $pool.begin().await?;
        let capture = TraceCapture::install();
        let error = $call(&mut transaction, $owner)
            .await
            .err()
            .ok_or(stringify!($call))?;
        let lines: Vec<_> = capture
            .log_lines()
            .iter()
            .map(ToString::to_string)
            .collect();
        let code = error.as_database_error().and_then(|error| error.code());
        assert_eq!(code.as_deref(), Some("22P02"));
        assert!(
            lines.iter().any(|line| line.contains("SQLSTATE 22P02")),
            "{lines:#?}"
        );
        assert!(lines.iter().all(|line| !line.contains(VALUE)), "{lines:#?}");
    }};
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_failed_revision_logs_its_cause_and_no_value() -> Result<(), Box<dyn Error>> {
    let (_fixture, pool) = fixture().await?;
    let owner = owner(&pool).await?;
    sqlx::raw_sql(REFUSED_WRITES).execute(&pool).await?;
    assert_failure_without_value!(pool, owner, next_revision);
    assert_failure_without_value!(pool, owner, ensure_owner);
    sqlx::raw_sql(UNREADABLE_ROWS).execute(&pool).await?;
    assert_failure_without_value!(pool, owner, current_revision);
    assert_failure_without_value!(pool, owner, current_revision_for_update);
    assert_failure_without_value!(pool, owner, purge_horizon);
    Ok(())
}
