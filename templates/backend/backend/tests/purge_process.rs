{% if context.auth_enabled and not context.worker %}use std::error::Error;

use baukit_audit::{
    AuditEvent, AuditLog as _, LoginMethod, Outcome, PostgresAuditLog, SubjectRef, TenantId,
};

use crate::config_loader::{CommandOutput, RunBounded as _, configured_command};
use crate::support::database;

const ENV_PREFIX: &str = "{{ context.app_env }}";

async fn purge_after(change: &'static str) -> Result<(CommandOutput, String), Box<dyn Error>> {
    let (fixture, pool) = database::start().await?;
    let login = AuditEvent::Login {
        subject: SubjectRef::from_uuid(uuid::Uuid::new_v4()),
        method: LoginMethod::Oidc,
        outcome: Outcome::Succeeded,
    };
    PostgresAuditLog::new(pool.clone())
        .append(&TenantId::new("tenant-a")?, &login, jiff::Timestamp::now())
        .await?;
    pool.close().await;
    let owner = database::owner_pool(&fixture).await?;
    sqlx::raw_sql(change).execute(&owner).await?;
    owner.close().await;

    let workdir = tempfile::tempdir()?;
    let output = configured_command(env!("CARGO_BIN_EXE_purge"), "populated")
        .current_dir(workdir.path())
        .env(format!("{ENV_PREFIX}_ENVIRONMENT"), "local")
        .env(
            format!("{ENV_PREFIX}__DATABASE__URL"),
            database::app_url(&fixture)?,
        )
        .run_bounded()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    drop(fixture);
    Ok((output, text))
}

#[tokio::test]
#[ignore = "requires a reachable Docker daemon; run explicitly for PostgreSQL verification"]
async fn the_purge_succeeds_on_an_intact_audit_chain() -> Result<(), Box<dyn Error>> {
    let (output, text) = purge_after("SELECT 1").await?;

    assert!(output.status.success(), "{text}");
    assert!(text.contains("baukit_audit_entries: success"), "{text}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires a reachable Docker daemon; run explicitly for PostgreSQL verification"]
async fn the_purge_fails_and_names_a_broken_audit_chain() -> Result<(), Box<dyn Error>> {
    let (output, text) = purge_after(
        "ALTER TABLE baukit_audit_entries DISABLE TRIGGER baukit_audit_entries_guard; \
         UPDATE baukit_audit_entries \
         SET payload = jsonb_set(payload, '{method}', '\"api_token\"') WHERE seq = 1; \
         ALTER TABLE baukit_audit_entries ENABLE TRIGGER baukit_audit_entries_guard;",
    )
    .await?;

    assert!(!output.status.success(), "{text}");
    assert!(text.contains("audit chain broken"), "{text}");
    assert!(
        text.contains("payload does not match its digest"),
        "the first broken entry: {text}"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires a reachable Docker daemon; run explicitly for PostgreSQL verification"]
async fn the_purge_fails_and_names_a_missing_right() -> Result<(), Box<dyn Error>> {
    let revoke = "REVOKE DELETE ON job_outbox FROM {{ context.app_crate }}_app";
    let (output, text) = purge_after(revoke).await?;

    assert!(!output.status.success(), "{text}");
    assert!(
        text.contains("permission denied for table job_outbox"),
        "{text}"
    );
    Ok(())
}
{% endif -%}
