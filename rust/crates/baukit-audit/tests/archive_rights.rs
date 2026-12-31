//! What a login with only the rights of the audit log may do once the tables of the archive exist.
use std::{error::Error, num::NonZeroU32};

use baukit_audit::{
    Actor, ArchiveStores, AuditArchive, AuditArchiveError, AuditChain, AuditEvent, AuditLog as _,
    LoginMethod, MemoryArchiveStore, NamedStore, Outcome,
    POSTGRES_ACTIVITY_DECISIONS_MIGRATION_SQL, POSTGRES_ACTIVITY_MIGRATION_SQL,
    POSTGRES_ARCHIVE_MIGRATION_SQL, POSTGRES_MIGRATION_SQL, PostgresAuditLog, RetentionCursor,
    RetentionPolicy, RetentionWork, StoreId, SubjectRef, TenantId,
};
use baukit_test::{PostgresAppRole, PostgresTestContainer, PostgresTestOptions};
use jiff::{SignedDuration, Timestamp};
use sqlx::{PgPool, postgres::PgPoolOptions};
use uuid::Uuid;

const APP_ROLE: &str = "audit_app";
/// The rights that a login needed before the archive.
const AUDIT_RIGHTS: &str = "GRANT USAGE ON SCHEMA public TO audit_app; \
    GRANT SELECT, INSERT, DELETE ON baukit_audit_entries TO audit_app; \
    GRANT UPDATE (payload) ON baukit_audit_entries TO audit_app; \
    GRANT SELECT, INSERT, UPDATE ON baukit_audit_heads TO audit_app; \
    GRANT SELECT, INSERT, DELETE ON baukit_audit_subjects TO audit_app";
/// What a schema with default privileges gives the login on every table that comes later.
const DEFAULT_RIGHTS: &str = "ALTER DEFAULT PRIVILEGES IN SCHEMA public \
    GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO audit_app";
/// The statement of the README for such a schema.
const REVOKE_WRITES: &str = "REVOKE INSERT, UPDATE, DELETE ON baukit_audit_archive_chains, \
    baukit_audit_archive_segments, baukit_audit_archive_objects, baukit_audit_archived_consents, \
    baukit_audit_archive_owners FROM audit_app";
const ARCHIVE_TABLES: [&str; 5] = [
    "baukit_audit_archive_chains",
    "baukit_audit_archive_segments",
    "baukit_audit_archive_objects",
    "baukit_audit_archived_consents",
    "baukit_audit_archive_owners",
];
const README: &str = include_str!("../README.md");
const INSUFFICIENT_PRIVILEGE: &str = "42501";

struct Fixture {
    _container: PostgresTestContainer,
    owner: PgPool,
    app: PgPool,
    log: PostgresAuditLog,
    start: Timestamp,
}

impl Fixture {
    /// The tables of the audit log, and one login that owns none of them.
    async fn before_the_archive() -> Result<Self, Box<dyn Error>> {
        let role = PostgresAppRole::new(APP_ROLE, "audit-app")?.with_migration_grants_only();
        let container = PostgresTestOptions::new()
            .with_app_role(role)
            .start()
            .await?;
        let owner = PgPool::connect(container.connection_url()).await?;
        for sql in [
            POSTGRES_MIGRATION_SQL,
            POSTGRES_ACTIVITY_MIGRATION_SQL,
            POSTGRES_ACTIVITY_DECISIONS_MIGRATION_SQL,
            AUDIT_RIGHTS,
        ] {
            sqlx::raw_sql(sql).execute(&owner).await?;
        }
        let url = container.app_connection_url().ok_or("no app role")?;
        let app = PgPoolOptions::new().max_connections(1).connect(url).await?;
        let log = PostgresAuditLog::new(app.clone());
        let start = Timestamp::from_second(Timestamp::now().as_second())? - days(1000);
        Ok(Self {
            _container: container,
            owner,
            app,
            log,
            start,
        })
    }

    async fn add_the_archive(&self) -> Result<(), sqlx::Error> {
        sqlx::raw_sql(POSTGRES_ARCHIVE_MIGRATION_SQL)
            .execute(&self.owner)
            .await?;
        Ok(())
    }

    async fn log_in(&self, tenant: &TenantId, day: i64) -> Result<(), Box<dyn Error>> {
        let login = AuditEvent::Login {
            subject: SubjectRef::from_uuid(Uuid::new_v4()),
            method: LoginMethod::Oidc,
            outcome: Outcome::Succeeded,
        };
        self.log
            .append(tenant, &login, self.start + days(day))
            .await?;
        Ok(())
    }

    async fn last_seq(&self, tenant: &TenantId) -> Result<Option<u64>, Box<dyn Error>> {
        let head = self.log.head(tenant, AuditChain::Main).await?;
        Ok(head.map(|head| head.seq))
    }

    async fn purge(&self, tenant: &TenantId) -> Result<u64, Box<dyn Error>> {
        let batch = self
            .log
            .retain_batch(
                tenant,
                &RetentionPolicy::default(),
                Timestamp::now(),
                RetentionCursor {
                    chain: AuditChain::Main,
                    work: RetentionWork::Delete,
                },
                NonZeroU32::new(10).ok_or("no rows")?,
            )
            .await?;
        Ok(batch.outcome.deleted)
    }

    /// Whether the login has every right to write `table`.
    async fn writes(&self, table: &str) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT has_table_privilege($1, $2, 'INSERT') AND has_table_privilege($1, $2, 'UPDATE') \
             AND has_table_privilege($1, $2, 'DELETE')",
        )
        .bind(APP_ROLE)
        .bind(table)
        .fetch_one(&self.owner)
        .await
    }

    async fn refusal(&self, sql: &'static str) -> Option<String> {
        let error = sqlx::raw_sql(sql).execute(&self.app).await.err()?;
        error
            .into_database_error()?
            .code()
            .map(|code| code.into_owned())
    }
}

fn days(count: i64) -> SignedDuration {
    SignedDuration::from_hours(24 * count)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_login_that_loses_its_default_rights_on_the_archive_still_appends()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::before_the_archive().await?;
    let (old, new) = (TenantId::new("old")?, TenantId::new("new")?);
    fixture.log_in(&old, 0).await?;
    sqlx::raw_sql(DEFAULT_RIGHTS)
        .execute(&fixture.owner)
        .await?;
    fixture.add_the_archive().await?;
    for table in ARCHIVE_TABLES {
        assert!(fixture.writes(table).await?, "{table}");
    }
    sqlx::raw_sql(REVOKE_WRITES).execute(&fixture.owner).await?;

    fixture.log_in(&old, 1).await?;
    fixture.log_in(&new, 1).await?;

    assert_eq!(fixture.last_seq(&old).await?, Some(2));
    assert_eq!(fixture.last_seq(&new).await?, Some(1));
    for refused in [
        "INSERT INTO baukit_audit_archive_chains (tenant_id, kind) VALUES ('other', 'main')",
        "UPDATE baukit_audit_archive_chains SET oldest_at = now()",
        "DELETE FROM baukit_audit_archive_chains",
        "INSERT INTO baukit_audit_archive_segments (id, kind, tenant_id, status, stores, deadline) \
         VALUES (gen_random_uuid(), 'main', 'old', 'writing', '{first}', now())",
        "UPDATE baukit_audit_archive_segments SET status = 'stored'",
        "UPDATE baukit_audit_archive_objects SET removing = true",
        "DELETE FROM baukit_audit_archive_objects",
        "UPDATE baukit_audit_archived_consents SET ended_at = now()",
        "DELETE FROM baukit_audit_archived_consents",
        "UPDATE baukit_audit_archive_owners SET bound = true",
        "SELECT baukit_audit_archive_follow_head()",
    ] {
        assert_eq!(
            fixture.refusal(refused).await.as_deref(),
            Some(INSUFFICIENT_PRIVILEGE),
            "{refused}"
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_login_with_the_rights_of_the_log_still_purges_and_records_erasures()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::before_the_archive().await?;
    let tenant = TenantId::new("tenant-a")?;
    fixture.add_the_archive().await?;
    fixture.log_in(&tenant, 0).await?;
    fixture.log_in(&tenant, 900).await?;

    assert_eq!(fixture.purge(&tenant).await?, 1);
    let head = fixture.log.head(&tenant, AuditChain::Main).await?;
    assert_eq!(head.map(|head| head.anchor_seq), Some(2));

    let erased = AuditEvent::SubjectErased {
        subject: SubjectRef::from_uuid(Uuid::new_v4()),
        actor: Actor::System,
        request_id: Uuid::new_v4(),
    };
    let entry = fixture
        .log
        .append(&tenant, &erased, Timestamp::now())
        .await?;
    assert_eq!(entry.chain, AuditChain::Main);
    Ok(())
}

/// The rights that the README gives the login of a job that archives only the chains, without `SELECT`.
fn rights_of_the_readme() -> Result<Vec<(String, String)>, Box<dyn Error>> {
    let (_, block) = README.split_once("GRANT ").ok_or("no rights")?;
    let (block, _) = block.split_once("-- Only with").ok_or("no end")?;
    let mut rights = Vec::new();
    for grant in block.split("GRANT ") {
        let (privileges, rest) = grant.split_once(" ON ").ok_or("no tables")?;
        let (tables, _) = rest.split_once(" TO archive_login;").ok_or("no login")?;
        for table in tables.split(',') {
            for privilege in privileges.split(", ") {
                rights.push((privilege.to_owned(), table.trim().to_owned()));
            }
        }
    }
    Ok(rights)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_archive_opens_with_the_rights_of_the_readme_and_names_each_missing_one()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::before_the_archive().await?;
    fixture.add_the_archive().await?;
    let change = async |sql: String| {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&fixture.owner)
            .await
    };
    change(format!(
        "REVOKE ALL ON ALL TABLES IN SCHEMA public FROM {APP_ROLE}"
    ))
    .await?;
    let rights = rights_of_the_readme()?;
    for (privilege, table) in &rights {
        change(format!("GRANT {privilege} ON {table} TO {APP_ROLE}")).await?;
    }
    let store = MemoryArchiveStore::new();
    let open = async || {
        let id = StoreId::new("first")?;
        let stores = ArchiveStores::One(NamedStore {
            id,
            store: store.clone(),
        });
        AuditArchive::open(fixture.app.clone(), stores, &RetentionPolicy::default()).await
    };

    let archive = open().await?;
    archive.archive_chains().await?;
    archive.verify_chains().await?;
    archive.remove_expired().await?;

    for (privilege, table) in &rights {
        change(format!("REVOKE {privilege} ON {table} FROM {APP_ROLE}")).await?;
        let Err(AuditArchiveError::MissingRight(missing)) = open().await else {
            return Err(format!("opens without {privilege} on {table}").into());
        };
        assert!(
            missing.contains(privilege) && missing.contains(table),
            "{missing}"
        );
        change(format!("GRANT {privilege} ON {table} TO {APP_ROLE}")).await?;
    }
    Ok(())
}

/// The session of the login resolves its temporary tables first.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_temporary_table_does_not_stand_in_for_the_archive() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::before_the_archive().await?;
    let tenant = TenantId::new("tenant-a")?;
    fixture.add_the_archive().await?;
    fixture.log_in(&tenant, 0).await?;
    fixture.log_in(&tenant, 1).await?;
    sqlx::raw_sql(
        "INSERT INTO baukit_audit_archive_segments (id, kind, tenant_id, status, stores, deadline) \
         VALUES ('00000000-0000-4000-8000-000000000001', 'main', 'tenant-a', 'writing', '{first}', now()); \
         UPDATE baukit_audit_archive_segments SET status = 'stored', first_seq = seq, \
           last_seq = seq, first_prev_hash = prev_hash, last_hash = entry.hash, \
           first_at = occurred_at, last_at = occurred_at \
         FROM baukit_audit_entries AS entry WHERE entry.seq = 1; \
         UPDATE baukit_audit_archive_chains AS chain SET first_seq = segment.first_seq, \
           first_prev_hash = segment.first_prev_hash \
         FROM baukit_audit_archive_segments AS segment;",
    )
    .execute(&fixture.owner)
    .await?;
    sqlx::raw_sql(
        "CREATE TEMPORARY TABLE baukit_audit_archive_segments AS \
         SELECT 'tenant-a'::text AS tenant_id, 'stored'::text AS status, 1::bigint AS first_seq, \
           head.anchor_prev_hash AS first_prev_hash, 2::bigint AS last_seq, head.hash AS last_hash \
         FROM baukit_audit_heads AS head; \
         CREATE TEMPORARY TABLE baukit_audit_archive_chains (tenant_id text, first_seq bigint)",
    )
    .execute(&fixture.app)
    .await?;

    let moved =
        sqlx::raw_sql("UPDATE baukit_audit_heads SET anchor_seq = 3, anchor_prev_hash = hash")
            .execute(&fixture.app)
            .await;
    let refused = moved.err().map(|error| error.to_string());
    let guard = "no stored segment holds the entries before the new anchor";
    assert!(refused.is_some_and(|text| text.contains(guard)));
    let head = fixture.log.head(&tenant, AuditChain::Main).await?;
    assert_eq!(head.map(|head| head.anchor_seq), Some(1));
    Ok(())
}
