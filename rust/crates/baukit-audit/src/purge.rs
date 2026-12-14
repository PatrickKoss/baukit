use std::sync::Arc;

use baukit_core::maintenance::{PurgeBatch, Purges};
use jiff::Timestamp;

use crate::{AuditError, AuditLog, ChainVerification, RetentionPolicy, TenantId};

const TENANT_PAGE: u32 = 500;

/// The purge of `baukit_audit_entries` for the maintenance run.
///
/// One batch verifies every tenant chain and then applies `policy`, so retention never removes
/// rows before a break in them is counted. Broken chains are the batch's
/// [`findings`](PurgeBatch::findings), and retention goes on. Use it instead of
/// [`AuditMaintenanceJob`](crate::AuditMaintenanceJob), not next to it.
#[must_use]
pub fn purges<L: AuditLog + 'static>(log: L, policy: RetentionPolicy) -> Purges {
    let verification = Arc::new(ChainVerification::new(log));
    Purges::new().with("baukit_audit_entries", move |now| {
        let verification = Arc::clone(&verification);
        async move {
            let summary = verification.verify_all().await?;
            let deleted = retain(verification.log(), &policy, now).await?;
            Ok::<_, AuditError>(PurgeBatch {
                deleted,
                more: false,
                findings: summary.broken,
            })
        }
    })
}

async fn retain(
    log: &impl AuditLog,
    policy: &RetentionPolicy,
    now: Timestamp,
) -> Result<u64, AuditError> {
    let mut deleted = 0_u64;
    let mut after: Option<TenantId> = None;
    loop {
        let tenants = log.tenants(after.as_ref(), TENANT_PAGE).await?;
        let Some(last) = tenants.last().cloned() else {
            return Ok(deleted);
        };
        for tenant in &tenants {
            let outcome = log.apply_retention(tenant, policy, now).await?;
            deleted = deleted.saturating_add(outcome.deleted);
        }
        after = Some(last);
    }
}
