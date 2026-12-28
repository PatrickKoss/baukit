use std::collections::BTreeSet;

use jiff::Timestamp;

use crate::{
    AuditError, AuditLog, ChainVerification, RetentionCursor, RetentionPolicy, TenantId,
    VerificationSummary, port::RETENTION_BATCH,
};

const ONE: u32 = 1;

/// Why a [`Pass`] failed.
#[derive(Debug)]
pub enum PassError {
    /// A chain could not be read. The verification logged the cause.
    Unread(AuditError),
    /// Listing the tenants or applying retention failed. The caller logs the cause.
    Store(AuditError),
}

impl From<PassError> for AuditError {
    fn from(error: PassError) -> Self {
        match error {
            PassError::Unread(error) | PassError::Store(error) => error,
        }
    }
}

/// What one step of a [`Pass`] did.
#[derive(Clone, Copy, Debug, Default)]
pub struct Step {
    pub deleted: u64,
    /// Broken chains, reported once when every chain is verified.
    pub broken: u64,
    pub more: bool,
}

impl Step {
    const MORE: Self = Self {
        deleted: 0,
        broken: 0,
        more: true,
    };
}

#[derive(Clone, Copy, Debug, Default)]
enum Phase {
    #[default]
    Verify,
    Retain,
}

/// One verify-then-retain pass in steps a caller can stop between.
///
/// A step verifies all chains of one tenant or does one batch of retention for one tenant. Every chain is
/// verified before the first row goes. A tenant with a chain that could not be read keeps its rows, and
/// the pass ends with an error after the other tenants are done. That is the first failure of retention,
/// or else of the verification.
#[derive(Debug, Default)]
pub struct Pass {
    phase: Phase,
    after: Option<TenantId>,
    summary: VerificationSummary,
    unread: BTreeSet<TenantId>,
    from: RetentionCursor,
    failed: Option<PassError>,
}

impl Pass {
    pub async fn step<L: AuditLog>(
        &mut self,
        verification: &ChainVerification<L>,
        policy: &RetentionPolicy,
        now: Timestamp,
    ) -> Result<Step, PassError> {
        let log = verification.log();
        let tenant = log
            .tenants(self.after.as_ref(), ONE)
            .await
            .map_err(PassError::Store)?
            .into_iter()
            .next();
        match (self.phase, tenant) {
            (Phase::Verify, Some(tenant)) => {
                if let Err(error) = verification.record(&tenant, &mut self.summary).await {
                    self.unread.insert(tenant.clone());
                    self.failed.get_or_insert(PassError::Unread(error));
                }
                self.after = Some(tenant);
                Ok(Step::MORE)
            }
            (Phase::Verify, None) => {
                self.summary.publish(self.unread.is_empty());
                self.phase = Phase::Retain;
                self.after = None;
                Ok(Step {
                    broken: self.summary.broken,
                    ..Step::MORE
                })
            }
            (Phase::Retain, Some(tenant)) if self.unread.contains(&tenant) => {
                self.after = Some(tenant);
                Ok(Step::MORE)
            }
            (Phase::Retain, Some(tenant)) => {
                let deleted = self.retain(log, tenant, policy, now).await;
                Ok(Step {
                    deleted,
                    ..Step::MORE
                })
            }
            (Phase::Retain, None) => self.failed.take().map_or(Ok(Step::default()), Err),
        }
    }

    async fn retain(
        &mut self,
        log: &impl AuditLog,
        tenant: TenantId,
        policy: &RetentionPolicy,
        now: Timestamp,
    ) -> u64 {
        let (deleted, next) = match log
            .retain_batch(&tenant, policy, now, self.from, RETENTION_BATCH)
            .await
        {
            Ok(batch) => (batch.outcome.deleted, batch.next),
            Err(error) => {
                if !matches!(self.failed, Some(PassError::Store(_))) {
                    self.failed = Some(PassError::Store(error));
                }
                (0, None)
            }
        };
        if next.is_none() {
            self.after = Some(tenant);
        }
        self.from = next.unwrap_or_default();
        deleted
    }
}
