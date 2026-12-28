use baukit_core::maintenance::Purges;
use baukit_ops::maintenance::Maintenance;
use jiff::SignedDuration;
use sqlx::PgPool;

use {{ context.app_crate }}_postgres::SYNCED_TABLES;

/// A device that pulls less often than this gets a full resync.
const TOMBSTONE_RETENTION: SignedDuration = SignedDuration::from_hours(90 * 24);

/// The maintenance run of this product{% if context.worker %}, which the worker starts daily{% else %}, which the `purge` binary starts{% endif %}.
#[must_use]
pub fn maintenance(pool: &PgPool) -> Maintenance {
    baukit_ops::maintenance::describe_metrics();
{% if context.auth_enabled %}    baukit_audit::describe_metrics();
{% endif %}    Maintenance::new(pool.clone(), purges(pool))
}

/// Every purge of this product. Add one for each table whose rows expire.
///
/// `baukit check` fails when a migration creates a baukit table that expires and no purge here
/// covers it.
#[must_use]
pub fn purges(pool: &PgPool) -> Purges {
{% if context.auth_enabled or context.worker or context.platform %}    Purges::new()
{% if context.auth_enabled %}        .with_all(baukit_auth::purges(pool))
        .with_all(baukit_data_subject::purges(pool))
{% endif %}{% if context.platform %}        .with_all(baukit_suite::platform::purges(pool))
{% endif %}        .with_all(baukit_sync::purge::tombstone_purges(
            pool,
            SYNCED_TABLES,
            TOMBSTONE_RETENTION,
        ))
{% if context.auth_enabled or context.worker %}        .with_all(
            baukit_jobs::PostgresJobStore::new(pool.clone())
                .purges(baukit_jobs::FINISHED_JOB_RETENTION),
        )
{% endif %}{% if context.auth_enabled %}        .with_all(baukit_audit::purges(
            baukit_audit::PostgresAuditLog::new(pool.clone()),
            baukit_audit::RetentionPolicy::default(),
        ))
        .with_all(baukit_audit::activity_purges(
            baukit_audit::PostgresActivityLog::new(pool.clone()),
        ))
{% endif %}{% else %}    baukit_sync::purge::tombstone_purges(pool, SYNCED_TABLES, TOMBSTONE_RETENTION)
{% endif %}}
