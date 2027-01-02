//! Docker-gated tests of the triggers that guard the tables of the archive.
use std::{error::Error, num::NonZeroU32};

use baukit_audit::{
    AuditChain, AuditEvent, AuditLog as _, ChainHead, LoginMethod, Outcome,
    POSTGRES_ARCHIVE_MIGRATION_SQL, POSTGRES_MIGRATION_SQL, PostgresAuditLog, RetentionCursor,
    RetentionPolicy, RetentionWork, SubjectRef, TenantId,
};
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::Timestamp as SqlxTimestamp;
use sqlx::PgPool;
use uuid::Uuid;

const ENTRIES: i64 = 3;
const VALIDATE_ACTIVITY: &str = "ALTER TABLE baukit_activity_entries VALIDATE CONSTRAINT \
     baukit_activity_entries_decision_check;";
const DELETE_FROM_MAIN: RetentionCursor = RetentionCursor {
    chain: AuditChain::Main,
    work: RetentionWork::Delete,
};

struct Fixture {
    _container: baukit_test::PostgresTestContainer,
    pool: PgPool,
    log: PostgresAuditLog,
    tenant: TenantId,
    start: Timestamp,
}

impl Fixture {
    /// A chain with three entries, a day apart, that began 1000 days ago.
    async fn new() -> Result<Self, Box<dyn Error>> {
        let migrations = crate::migrations::migrations()?;
        let container = baukit_test::start_postgres_with_migrations(migrations).await?;
        let pool = PgPool::connect(container.connection_url()).await?;
        let log = PostgresAuditLog::new(pool.clone());
        let now = Timestamp::from_second(Timestamp::now().as_second())?;
        let fixture = Self {
            _container: container,
            pool,
            log,
            tenant: TenantId::new("tenant-a")?,
            start: now - days(1000),
        };
        for day in 0..ENTRIES {
            let login = AuditEvent::Login {
                subject: SubjectRef::from_uuid(Uuid::new_v4()),
                method: LoginMethod::Oidc,
                outcome: Outcome::Succeeded,
            };
            fixture
                .log
                .append(&fixture.tenant, &login, fixture.start + days(day))
                .await?;
        }
        Ok(fixture)
    }

    async fn oldest_at(&self) -> Result<Option<Timestamp>, sqlx::Error> {
        let at: Option<SqlxTimestamp> = sqlx::query_scalar(
            "SELECT oldest_at FROM baukit_audit_archive_chains WHERE tenant_id = $1",
        )
        .bind(self.tenant.as_str())
        .fetch_one(&self.pool)
        .await?;
        Ok(at.map(SqlxTimestamp::to_jiff))
    }

    async fn head(&self) -> Result<ChainHead, Box<dyn Error>> {
        let head = self.log.head(&self.tenant, AuditChain::Main).await?;
        head.ok_or_else(|| "no head".into())
    }

    /// Deletes the expired start of the chain, at most `rows` entries.
    async fn purge(&self, rows: u32) -> Result<u64, Box<dyn Error>> {
        let batch = self
            .log
            .retain_batch(
                &self.tenant,
                &RetentionPolicy::default(),
                Timestamp::now(),
                DELETE_FROM_MAIN,
                NonZeroU32::new(rows).ok_or("no rows")?,
            )
            .await?;
        Ok(batch.outcome.deleted)
    }

    /// Lets the chain begin with the entry `seq`, as a version without the archive does.
    async fn move_anchor(&self, seq: i64) -> Result<u64, sqlx::Error> {
        let moved = sqlx::query(
            "UPDATE baukit_audit_heads AS head SET anchor_seq = entry.seq, \
               anchor_prev_hash = entry.prev_hash \
             FROM baukit_audit_entries AS entry \
             WHERE head.tenant_id = $1 AND entry.tenant_id = $1 AND entry.seq = $2",
        )
        .bind(self.tenant.as_str())
        .bind(seq)
        .execute(&self.pool)
        .await?;
        Ok(moved.rows_affected())
    }

    async fn run(&self, sql: &'static str, segment: Uuid) -> Result<u64, sqlx::Error> {
        let done = sqlx::query(sql).bind(segment).execute(&self.pool).await?;
        Ok(done.rows_affected())
    }

    async fn writing_segment(&self) -> Result<Uuid, sqlx::Error> {
        let segment = Uuid::new_v4();
        self.run(
            "INSERT INTO baukit_audit_archive_segments (id, kind, tenant_id, status, stores, deadline) \
             VALUES ($1, 'main', 'tenant-a', 'writing', '{first}', now())",
            segment,
        )
        .await?;
        Ok(segment)
    }

    /// Records a segment with the first entry of the chain and leaves the entry where it is.
    async fn first_entry_stored(&self) -> Result<Uuid, sqlx::Error> {
        let segment = self.writing_segment().await?;
        self.run(
            "UPDATE baukit_audit_archive_segments SET status = 'stored', first_seq = seq, \
               last_seq = seq, first_prev_hash = prev_hash, last_hash = entry.hash, \
               first_at = occurred_at, last_at = occurred_at \
             FROM baukit_audit_entries AS entry WHERE id = $1 AND entry.seq = 1",
            segment,
        )
        .await?;
        self.run(
            "UPDATE baukit_audit_archive_chains AS chain SET first_seq = segment.first_seq, \
               first_prev_hash = segment.first_prev_hash \
             FROM baukit_audit_archive_segments AS segment WHERE segment.id = $1",
            segment,
        )
        .await?;
        Ok(segment)
    }
}

fn days(count: i64) -> SignedDuration {
    SignedDuration::from_hours(24 * count)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_row_of_a_chain_follows_its_oldest_entry() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    assert_eq!(fixture.oldest_at().await?, Some(fixture.start));

    assert_eq!(fixture.purge(1).await?, 1);
    assert_eq!(fixture.oldest_at().await?, Some(fixture.start + days(1)));

    assert_eq!(fixture.purge(10).await?, 2);
    assert_eq!(fixture.oldest_at().await?, None);

    let login = AuditEvent::Login {
        subject: SubjectRef::from_uuid(Uuid::new_v4()),
        method: LoginMethod::Oidc,
        outcome: Outcome::Succeeded,
    };
    let later = fixture.start + days(900);
    fixture.log.append(&fixture.tenant, &login, later).await?;
    assert_eq!(fixture.oldest_at().await?, Some(later));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_migration_adds_the_chains_that_exist_already() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    sqlx::raw_sql(
        "DROP FUNCTION baukit_audit_archive_follow_head, baukit_audit_archive_anchor_guard, \
           baukit_audit_archive_end_consents, baukit_audit_archive_started CASCADE; \
         DROP TABLE baukit_audit_archived_consents, baukit_audit_archive_objects, \
           baukit_audit_archive_segments, baukit_audit_archive_chains, \
           baukit_audit_archive_owners;",
    )
    .execute(&fixture.pool)
    .await?;
    sqlx::raw_sql(POSTGRES_ARCHIVE_MIGRATION_SQL)
        .execute(&fixture.pool)
        .await?;
    assert_eq!(fixture.oldest_at().await?, Some(fixture.start));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn without_the_activity_feed_the_migration_needs_one_statement_less()
-> Result<(), Box<dyn Error>> {
    let container = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    sqlx::raw_sql(POSTGRES_MIGRATION_SQL).execute(&pool).await?;
    let (before, after) = POSTGRES_ARCHIVE_MIGRATION_SQL
        .split_once(VALIDATE_ACTIVITY)
        .ok_or("the statement of the README is gone")?;
    let mut connection = pool.acquire().await?;
    for part in [before, after] {
        sqlx::raw_sql(part).execute(&mut *connection).await?;
    }
    let archive: bool =
        sqlx::query_scalar("SELECT to_regclass('baukit_audit_archive_chains') IS NOT NULL")
            .fetch_one(&pool)
            .await?;
    assert!(archive);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_archived_chain_loses_only_entries_that_a_segment_holds() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    fixture.first_entry_stored().await?;

    assert_eq!(fixture.purge(2).await?, 0);
    assert!(fixture.move_anchor(3).await.is_err());
    assert_eq!(fixture.head().await?.anchor_seq, 1);

    assert_eq!(fixture.move_anchor(2).await?, 1);
    assert!(fixture.move_anchor(3).await.is_err());
    assert_eq!(fixture.head().await?.anchor_seq, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_segment_changes_only_in_the_order_of_its_life() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let segment = fixture.writing_segment().await?;
    let second_writer = fixture.writing_segment().await;
    assert!(second_writer.is_err());
    for refused in [
        "DELETE FROM baukit_audit_archive_segments WHERE id = $1",
        "UPDATE baukit_audit_archive_segments SET status = 'emptied' WHERE id = $1",
        "UPDATE baukit_audit_archive_segments SET status = 'expiring' WHERE id = $1",
        "UPDATE baukit_audit_archive_segments SET status = 'stored' WHERE id = $1",
        "UPDATE baukit_audit_archive_segments SET deadline = now() + interval '1 day' WHERE id = $1",
    ] {
        assert!(fixture.run(refused, segment).await.is_err(), "{refused}");
    }
    for allowed in [
        "UPDATE baukit_audit_archive_segments SET status = 'abandoned' WHERE id = $1",
        "UPDATE baukit_audit_archive_segments SET status = 'emptied' WHERE id = $1",
        "DELETE FROM baukit_audit_archive_segments WHERE id = $1",
    ] {
        assert_eq!(fixture.run(allowed, segment).await?, 1, "{allowed}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_stored_segment_expires_only_behind_the_start_of_the_archive()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let segment = fixture.first_entry_stored().await?;
    let expire = "UPDATE baukit_audit_archive_segments SET status = 'expiring' WHERE id = $1";
    let skip_ahead = "UPDATE baukit_audit_archive_chains AS chain SET first_seq = 3, \
         first_prev_hash = segment.last_hash \
         FROM baukit_audit_archive_segments AS segment WHERE segment.id = $1";
    let move_start = "UPDATE baukit_audit_archive_chains AS chain SET first_seq = 2, \
         first_prev_hash = segment.last_hash \
         FROM baukit_audit_archive_segments AS segment WHERE segment.id = $1";

    assert!(fixture.run(expire, segment).await.is_err());
    assert!(fixture.run(skip_ahead, segment).await.is_err());
    assert_eq!(fixture.run(move_start, segment).await?, 1);
    assert_eq!(fixture.run(expire, segment).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_archive_tables_cannot_be_truncated() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let truncated =
        sqlx::raw_sql("TRUNCATE baukit_audit_archive_segments, baukit_audit_archive_objects")
            .execute(&fixture.pool)
            .await;
    assert!(truncated.is_err());
    let truncated = sqlx::raw_sql("TRUNCATE baukit_audit_archive_chains CASCADE")
        .execute(&fixture.pool)
        .await;
    assert!(truncated.is_err());
    Ok(())
}
