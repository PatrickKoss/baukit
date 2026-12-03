//! The `confidential_read` event: its documented encoding, and the repository pattern that writes
//! one entry per read of a record holding a `confidential-prototype` column.
use std::{error::Error, path::PathBuf};

use baukit_audit::{
    Actor, AuditAction, AuditError, AuditEvent, AuditEvents, Code, Confidential, ConfidentialRead,
    DataClass, PostgresAuditEvents, SubjectRef, TenantId, payload_bytes,
};
use jiff::Timestamp;
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

fn lp(out: &mut Vec<u8>, value: &str) -> TestResult {
    let len = u32::try_from(value.len())?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(value.as_bytes());
    Ok(())
}

fn present(out: &mut Vec<u8>, name: &str, value: &str) -> TestResult {
    lp(out, name)?;
    out.push(1);
    lp(out, value)
}

#[test]
fn confidential_read_follows_the_documented_encoding() -> TestResult {
    let reader = Uuid::parse_str("0190a4c2-7e11-7c3a-9f00-00000000b0b0")?;
    let record = Uuid::parse_str("0190a4c2-7e11-7c3a-9f00-0000000c0de0")?;
    let event = AuditEvent::ConfidentialRead {
        actor: Actor::Subject(SubjectRef::from_uuid(reader)),
        table: Code::new("prototypes")?,
        record_id: record,
        purpose: Code::new("design-review")?,
    };
    let mut expected = Vec::new();
    lp(&mut expected, "baukit-audit/payload/v1")?;
    lp(&mut expected, "confidential_read")?;
    present(
        &mut expected,
        "actor",
        "0190a4c2-7e11-7c3a-9f00-00000000b0b0",
    )?;
    present(&mut expected, "table", "prototypes")?;
    present(
        &mut expected,
        "record_id",
        "0190a4c2-7e11-7c3a-9f00-0000000c0de0",
    )?;
    present(&mut expected, "purpose", "design-review")?;
    assert_eq!(payload_bytes(&event)?, expected);
    assert_eq!(event.data_class(), DataClass::Security);
    assert_eq!(event.subject(), Some(SubjectRef::from_uuid(reader)));
    Ok(())
}

#[test]
fn a_system_read_has_no_subject() -> TestResult {
    let event = AuditEvent::ConfidentialRead {
        actor: Actor::System,
        table: Code::new("prototypes")?,
        record_id: Uuid::new_v4(),
        purpose: Code::new("backup")?,
    };
    assert_eq!(event.subject(), None);
    let json = serde_json::to_value(&event)?;
    assert_eq!(json["type"], "confidential_read");
    assert_eq!(serde_json::from_value::<AuditEvent>(json)?, event);
    Ok(())
}

/// A product repository over a table whose `drawing` column the inventory classes
/// `confidential-prototype`.
struct PrototypeRepository<A> {
    pool: PgPool,
    audit: A,
    table: Code,
}

impl<A: AuditEvents> PrototypeRepository<A> {
    async fn drawing(
        &self,
        owner: &str,
        id: Uuid,
        purpose: &Code,
    ) -> Result<Option<String>, AuditError> {
        let stored: Option<Confidential<String>> =
            sqlx::query_scalar("SELECT drawing FROM prototypes WHERE owner_id = $1 AND id = $2")
                .bind(owner)
                .bind(id)
                .fetch_optional(&self.pool)
                .await?;
        let Some(drawing) = stored else {
            return Ok(None);
        };
        let read = ConfidentialRead {
            actor: Some(owner),
            table: &self.table,
            record_id: id,
            purpose,
        };
        drawing
            .reveal(&self.audit, read, Timestamp::now())
            .await
            .map(Some)
    }
}

struct BrokenAudit;

impl AuditEvents for BrokenAudit {
    async fn record(&self, _action: AuditAction<'_>, _at: Timestamp) -> Result<(), AuditError> {
        Err(AuditError::Corrupt("audit log is down"))
    }
}

#[tokio::test]
async fn a_failed_audit_write_withholds_the_value() -> TestResult {
    let (table, purpose) = (Code::new("prototypes")?, Code::new("design-review")?);
    let read = ConfidentialRead {
        actor: None,
        table: &table,
        record_id: Uuid::new_v4(),
        purpose: &purpose,
    };
    let value = Confidential::new("body-in-white v3");
    assert!(!format!("{value:?}").contains("body-in-white"));
    let revealed = value.reveal(&BrokenAudit, read, Timestamp::now()).await;
    assert!(revealed.is_err(), "{revealed:?}");
    Ok(())
}

async fn entries(pool: &PgPool) -> Result<Vec<(String, serde_json::Value)>, Box<dyn Error>> {
    Ok(sqlx::query_as(
        "SELECT event_type, payload FROM baukit_audit_entries WHERE tenant_id = 'tenant-a' ORDER BY seq",
    )
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_read_of_a_prototype_record_writes_exactly_one_entry() -> TestResult {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let container = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    sqlx::query("CREATE TABLE prototypes (id uuid PRIMARY KEY, owner_id text NOT NULL, drawing text NOT NULL)")
        .execute(&pool)
        .await?;
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO prototypes (id, owner_id, drawing) VALUES ($1, 'engineer', 'body-in-white v3')")
        .bind(id)
        .execute(&pool)
        .await?;
    let repository = PrototypeRepository {
        pool: pool.clone(),
        audit: PostgresAuditEvents::new(pool.clone(), TenantId::new("tenant-a")?),
        table: Code::new("prototypes")?,
    };
    let purpose = Code::new("design-review")?;

    let drawing = repository.drawing("engineer", id, &purpose).await?;
    assert_eq!(drawing.as_deref(), Some("body-in-white v3"));
    let written = entries(&pool).await?;
    assert_eq!(written.len(), 1, "{written:?}");
    let (event_type, payload) = &written[0];
    assert_eq!(event_type, "confidential_read");
    assert_eq!(payload["table"], "prototypes");
    assert_eq!(payload["record_id"], id.to_string());
    assert_eq!(payload["purpose"], "design-review");
    let pseudonym: Uuid = sqlx::query_scalar(
        "SELECT subject FROM baukit_audit_subjects WHERE tenant_id = 'tenant-a' AND external_id = 'engineer'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(payload["actor"]["subject"], pseudonym.to_string());

    let denied = repository.drawing("someone-else", id, &purpose).await?;
    assert_eq!(denied, None);
    assert_eq!(entries(&pool).await?.len(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_export_names_the_account_only_when_it_asked_itself() -> TestResult {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let container = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    let audit = PostgresAuditEvents::new(pool.clone(), TenantId::new("tenant-a")?);
    let (account, request_id) = ("engineer", Uuid::new_v4());
    for action in [
        AuditAction::OwnDataExported {
            account,
            request_id,
        },
        AuditAction::DataExported {
            account,
            request_id,
        },
    ] {
        audit.record(action, Timestamp::now()).await?;
    }
    let written = entries(&pool).await?;
    let kinds: Vec<_> = written
        .iter()
        .map(|(event, payload)| (event.as_str(), payload["actor"]["kind"].as_str()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("data_exported", Some("subject")),
            ("data_exported", Some("system"))
        ]
    );
    Ok(())
}
