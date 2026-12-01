use baukit_telemetry::{metrics, tracing};

use crate::{AuditError, AuditLog, ChainBreak, ChainVerifier, TenantId, VerifyError};

/// Counter of tenant chain verifications by `outcome` (`intact`, `broken`, `error`).
pub const VERIFICATIONS_METRIC: &str = "audit_chain_verifications_total";
/// Gauge of tenants whose chain was broken in the last full pass.
pub const BROKEN_TENANTS_METRIC: &str = "audit_chain_broken_tenants";

const PAGE: u32 = 500;

/// The result of verifying one tenant's chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TenantVerification {
    /// Every entry from the anchor to the head links up. Holds the number checked.
    Intact(u64),
    Broken(ChainBreak),
}

/// Totals of a pass over every tenant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VerificationSummary {
    pub intact: u64,
    pub broken: u64,
}

#[derive(Clone, Copy)]
enum Outcome {
    Intact,
    Broken,
    Error,
}

impl Outcome {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Intact => "intact",
            Self::Broken => "broken",
            Self::Error => "error",
        }
    }
}

/// Verifies tenant chains through an [`AuditLog`] and records the metrics.
#[derive(Clone, Debug)]
pub struct ChainVerification<L> {
    log: L,
}

pub fn describe_metrics() {
    metrics::describe_counter!(
        VERIFICATIONS_METRIC,
        "Audit chain verifications per tenant by outcome"
    );
    metrics::describe_gauge!(
        BROKEN_TENANTS_METRIC,
        "Tenants whose audit chain failed the last verification pass"
    );
}

impl<L: AuditLog> ChainVerification<L> {
    #[must_use]
    pub const fn new(log: L) -> Self {
        Self { log }
    }

    #[must_use]
    pub const fn log(&self) -> &L {
        &self.log
    }

    /// Walks one tenant's chain from its anchor to its head. A tenant without a head is intact.
    ///
    /// # Errors
    ///
    /// [`AuditError`] when the store fails; a broken chain is a result, not an error.
    pub async fn verify_tenant(&self, tenant: &TenantId) -> Result<TenantVerification, AuditError> {
        let Some(head) = self.log.head(tenant).await? else {
            return Ok(TenantVerification::Intact(0));
        };
        let mut verifier = ChainVerifier::new(tenant, &head);
        loop {
            let after = verifier.next_seq().saturating_sub(1);
            let page = self.log.entries(tenant, after, PAGE).await?;
            if page.is_empty() {
                break;
            }
            for entry in &page {
                match verifier.check(entry) {
                    Ok(()) => {}
                    Err(VerifyError::Break(chain_break)) => {
                        return Ok(TenantVerification::Broken(chain_break));
                    }
                    Err(VerifyError::Audit(error)) => return Err(error),
                }
            }
        }
        Ok(match verifier.finish(&head) {
            Ok(count) => TenantVerification::Intact(count),
            Err(chain_break) => TenantVerification::Broken(chain_break),
        })
    }

    /// Verifies every tenant, records one `audit_chain_verifications_total` sample per tenant
    /// and sets `audit_chain_broken_tenants`.
    ///
    /// # Errors
    ///
    /// [`AuditError`] when listing tenants fails. A tenant whose read fails counts as `error`.
    pub async fn verify_all(&self) -> Result<VerificationSummary, AuditError> {
        let mut summary = VerificationSummary::default();
        let mut after: Option<TenantId> = None;
        loop {
            let tenants = self.log.tenants(after.as_ref(), PAGE).await?;
            let Some(last) = tenants.last().cloned() else {
                break;
            };
            for tenant in &tenants {
                self.record(tenant, &mut summary).await;
            }
            after = Some(last);
        }
        let broken = u32::try_from(summary.broken).unwrap_or(u32::MAX);
        metrics::gauge!(BROKEN_TENANTS_METRIC).set(f64::from(broken));
        Ok(summary)
    }

    async fn record(&self, tenant: &TenantId, summary: &mut VerificationSummary) {
        let outcome = match self.verify_tenant(tenant).await {
            Ok(TenantVerification::Intact(_)) => {
                summary.intact = summary.intact.saturating_add(1);
                Outcome::Intact
            }
            Ok(TenantVerification::Broken(chain_break)) => {
                summary.broken = summary.broken.saturating_add(1);
                tracing::error!(message = "audit chain broken", reason = %chain_break);
                tracing::debug!(message = "audit chain broken for tenant", tenant = %tenant);
                Outcome::Broken
            }
            Err(error) => {
                tracing::warn!(message = "audit chain verification failed", error = %error);
                Outcome::Error
            }
        };
        metrics::counter!(VERIFICATIONS_METRIC, "outcome" => outcome.as_str()).increment(1);
    }
}
