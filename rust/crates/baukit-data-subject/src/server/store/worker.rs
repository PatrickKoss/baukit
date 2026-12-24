//! The SQL the execution worker runs inside its job transaction.
use jiff::Timestamp;
use jiff_sqlx::ToSqlx;
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

/// The signed result columns of one operation.
pub(in crate::server) struct ResultRow {
    pub operation_id: Uuid,
    pub status: String,
    pub completed_at: Timestamp,
    pub categories: Value,
    pub restrictions: Value,
    pub receipt: Value,
    pub parts: Value,
    pub export_expires_at: Option<Timestamp>,
}

/// The start of the identity deletion that an operation waits for.
pub(in crate::server) struct IdentityDeletion {
    pub categories: Value,
    pub restrictions: Value,
    pub started_at: Timestamp,
}

/// One stored export part.
pub(in crate::server) struct ExportPartRow<'a> {
    pub operation_id: Uuid,
    pub part_number: i64,
    pub json_bytes: Vec<u8>,
    pub sha256: &'a str,
    pub bytes: i64,
    pub expires_at: Timestamp,
}

pub(in crate::server) async fn delete_job(
    connection: &mut PgConnection,
    job_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM job_outbox WHERE id = $1")
        .bind(job_id)
        .execute(connection)
        .await?;
    Ok(())
}

pub(in crate::server) async fn start_identity_deletion(
    connection: &mut PgConnection,
    id: Uuid,
    started: IdentityDeletion,
) -> sqlx::Result<Timestamp> {
    let started_at: jiff_sqlx::Timestamp = sqlx::query_scalar("UPDATE data_subject_operations SET categories = $2, restrictions = $3, identity_deletion_started_at = $4 WHERE id = $1 RETURNING identity_deletion_started_at")
        .bind(id)
        .bind(started.categories)
        .bind(started.restrictions)
        .bind(started.started_at.to_sqlx())
        .fetch_one(connection)
        .await?;
    Ok(started_at.to_jiff())
}

pub(in crate::server) async fn link_identity_operation(
    connection: &mut PgConnection,
    id: Uuid,
    identity_operation_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO data_subject_identity_operations (operation_id, identity_operation_id) VALUES ($1, $2)")
        .bind(id)
        .bind(identity_operation_id)
        .execute(connection)
        .await?;
    Ok(())
}

pub(in crate::server) async fn identity_deletion_started_at(
    connection: &mut PgConnection,
    id: Uuid,
) -> sqlx::Result<Option<Timestamp>> {
    let started_at: Option<jiff_sqlx::Timestamp> = sqlx::query_scalar(
        "SELECT identity_deletion_started_at FROM data_subject_operations WHERE id = $1",
    )
    .bind(id)
    .fetch_one(connection)
    .await?;
    Ok(started_at.map(|started_at| started_at.to_jiff()))
}

pub(in crate::server) async fn identity_operation_states(
    connection: &mut PgConnection,
    id: Uuid,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT identity_operation.state FROM erasure_operations AS identity_operation JOIN data_subject_identity_operations AS dependency ON dependency.identity_operation_id = identity_operation.id WHERE dependency.operation_id = $1")
        .bind(id)
        .fetch_all(connection)
        .await
}

pub(in crate::server) async fn fail_operation(
    connection: &mut PgConnection,
    id: Uuid,
    error_code: &str,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE data_subject_operations SET status = 'failed', completed_at = now(), error_code = $2 WHERE id = $1")
        .bind(id)
        .bind(error_code)
        .execute(connection)
        .await?;
    Ok(())
}

pub(in crate::server) async fn insert_export_part(
    connection: &mut PgConnection,
    part: ExportPartRow<'_>,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO data_subject_export_parts (operation_id, part_number, json_bytes, sha256, bytes, expires_at) VALUES ($1, $2, $3, $4, $5, $6)")
        .bind(part.operation_id)
        .bind(part.part_number)
        .bind(part.json_bytes)
        .bind(part.sha256)
        .bind(part.bytes)
        .bind(part.expires_at.to_sqlx())
        .execute(connection)
        .await?;
    Ok(())
}

pub(in crate::server) async fn write_result(
    connection: &mut PgConnection,
    row: ResultRow,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE data_subject_operations SET status = $2, completed_at = $3, categories = $4, restrictions = $5, receipt = $6, parts = $7, export_expires_at = $8 WHERE id = $1")
        .bind(row.operation_id)
        .bind(row.status)
        .bind(row.completed_at.to_sqlx())
        .bind(row.categories)
        .bind(row.restrictions)
        .bind(row.receipt)
        .bind(row.parts)
        .bind(row.export_expires_at.map(ToSqlx::to_sqlx))
        .execute(connection)
        .await?;
    Ok(())
}
