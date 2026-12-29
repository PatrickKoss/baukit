use baukit_core::{
    clock::{Clock, SystemClock},
    error_text::error_without_values,
};
use baukit_telemetry::{metrics, tracing};

use crate::{
    AuditChain, AuditError, AuditLog, ChainBreak, ChainHead, ChainVerifier, TenantId, VerifyError,
};

/// Counter of tenant chain verifications by `outcome` (`intact`, `broken`, `error`).
pub const VERIFICATIONS_METRIC: &str = "audit_chain_verifications_total";
/// Gauge of tenants with a broken chain in the last full pass.
pub const BROKEN_TENANTS_METRIC: &str = "audit_chain_broken_tenants";
/// Gauge of the Unix time at which this process last set [`BROKEN_TENANTS_METRIC`].
pub const LAST_VERIFIED_METRIC: &str = "audit_chain_last_verified_timestamp_seconds";

const PAGE: u32 = 500;

/// The result of verifying the chains of one tenant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TenantVerification {
    /// Every entry of each chain links up from the anchor to the head. Holds the number checked.
    Intact(u64),
    /// The first broken chain.
    Broken(AuditChain, ChainBreak),
}

/// Totals of a pass over every tenant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VerificationSummary {
    pub intact: u64,
    pub broken: u64,
}

impl VerificationSummary {
    pub(crate) fn publish(&self, every_chain_read: bool) {
        if every_chain_read || self.broken > 0 {
            let broken = u32::try_from(self.broken).unwrap_or(u32::MAX);
            metrics::gauge!(BROKEN_TENANTS_METRIC).set(f64::from(broken));
            metrics::gauge!(LAST_VERIFIED_METRIC)
                .set(SystemClock.now().as_duration().as_secs_f64());
        }
    }
}

#[derive(Default)]
struct TenantCheck {
    entries: u64,
    broken: Option<(AuditChain, ChainBreak)>,
    unread: Option<AuditError>,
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
        "Tenants with an audit chain that failed the last verification pass"
    );
    metrics::describe_gauge!(
        LAST_VERIFIED_METRIC,
        metrics::Unit::Seconds,
        "Unix time of the verification pass that set audit_chain_broken_tenants"
    );
    #[cfg(feature = "archive-job")]
    crate::archive_job::describe_archive_metrics();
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

    /// Walks each chain of one tenant from its anchor to its head. A chain without a head is intact.
    ///
    /// Appends and retention may run at the same time. The walk ends at the head it read first and
    /// then checks up to one page of the entries appended since. If retention deletes entries the
    /// walk still needs, it starts again from the new anchor.
    ///
    /// # Errors
    ///
    /// [`AuditError`] when the store fails and no chain is known to be broken. A broken chain is a result,
    /// not an error.
    pub async fn verify_tenant(&self, tenant: &TenantId) -> Result<TenantVerification, AuditError> {
        let check = self.check_tenant(tenant).await;
        match (check.broken, check.unread) {
            (Some((chain, chain_break)), _) => Ok(TenantVerification::Broken(chain, chain_break)),
            (None, Some(error)) => Err(error),
            (None, None) => Ok(TenantVerification::Intact(check.entries)),
        }
    }

    async fn check_tenant(&self, tenant: &TenantId) -> TenantCheck {
        let mut check = TenantCheck::default();
        for chain in AuditChain::ALL {
            match self.verify_chain(tenant, chain).await {
                Ok(entries) => check.entries = check.entries.saturating_add(entries),
                Err(VerifyError::Audit(error)) => {
                    check.unread.get_or_insert(error);
                }
                Err(VerifyError::Break(chain_break)) => {
                    check.broken.get_or_insert((chain, chain_break));
                }
            }
        }
        check
    }

    async fn verify_chain(&self, tenant: &TenantId, chain: AuditChain) -> Result<u64, VerifyError> {
        let Some(mut head) = self.log.head(tenant, chain).await? else {
            return Ok(0);
        };
        loop {
            let chain_break = match self.walk(tenant, chain, &head).await {
                Err(VerifyError::Break(chain_break)) => chain_break,
                walked => return walked,
            };
            let latest = self.log.head(tenant, chain).await?;
            match (chain_break.first_missing(), latest) {
                (Some(missing), Some(latest)) if missing < latest.anchor_seq => head = latest,
                _ => return Err(chain_break.into()),
            }
        }
    }

    async fn walk(
        &self,
        tenant: &TenantId,
        chain: AuditChain,
        head: &ChainHead,
    ) -> Result<u64, VerifyError> {
        let mut verifier = ChainVerifier::new(tenant, chain, head);
        while verifier.next_seq() <= head.seq {
            let after = verifier.next_seq().saturating_sub(1);
            let page = self.log.entries(tenant, chain, after, PAGE).await?;
            let mut known = page.iter().filter(|entry| entry.seq <= head.seq).peekable();
            if known.peek().is_none() {
                break;
            }
            for entry in known {
                verifier.check(entry)?;
            }
        }
        let checked = verifier.finish(head)?;
        Ok(checked.saturating_add(self.check_appended(tenant, chain, head).await?))
    }

    async fn check_appended(
        &self,
        tenant: &TenantId,
        chain: AuditChain,
        head: &ChainHead,
    ) -> Result<u64, VerifyError> {
        let page = self.log.entries(tenant, chain, head.seq, PAGE).await?;
        let Some(last) = page.last() else {
            return Ok(0);
        };
        let Some(latest) = self.log.head(tenant, chain).await? else {
            return Err(AuditError::Corrupt("the head of a chain with entries is gone").into());
        };
        let mut verifier = ChainVerifier::after(tenant, chain, head);
        for entry in &page {
            verifier.check(entry)?;
        }
        if latest.seq <= last.seq {
            return Ok(verifier.finish(&latest)?);
        }
        Ok(u64::try_from(page.len()).unwrap_or(u64::MAX))
    }

    /// Verifies every tenant, records one `audit_chain_verifications_total` sample per tenant
    /// and sets `audit_chain_broken_tenants` and `audit_chain_last_verified_timestamp_seconds`.
    ///
    /// # Errors
    ///
    /// [`AuditError`] when listing tenants fails, or when a chain could not be read. The other
    /// chains are verified in that case, and the pass then sets the two gauges only when it found
    /// a break.
    pub async fn verify_all(&self) -> Result<VerificationSummary, AuditError> {
        let mut summary = VerificationSummary::default();
        let mut unread = None;
        let mut after: Option<TenantId> = None;
        loop {
            let tenants = self.log.tenants(after.as_ref(), PAGE).await?;
            let Some(last) = tenants.last().cloned() else {
                break;
            };
            for tenant in &tenants {
                if let Err(error) = self.record(tenant, &mut summary).await {
                    unread.get_or_insert(error);
                }
            }
            after = Some(last);
        }
        summary.publish(unread.is_none());
        unread.map_or(Ok(summary), Err)
    }

    pub(crate) async fn record(
        &self,
        tenant: &TenantId,
        summary: &mut VerificationSummary,
    ) -> Result<(), AuditError> {
        let check = self.check_tenant(tenant).await;
        if let Some(error) = &check.unread {
            tracing::warn!(
                message = "audit chain verification failed",
                error = error_without_values(error)
            );
        }
        let outcome = if let Some((chain, chain_break)) = &check.broken {
            summary.broken = summary.broken.saturating_add(1);
            tracing::error!(message = "audit chain broken", chain = chain.as_str(), reason = %chain_break);
            tracing::debug!(message = "audit chain broken for tenant", tenant = %tenant);
            Outcome::Broken
        } else if check.unread.is_some() {
            Outcome::Error
        } else {
            summary.intact = summary.intact.saturating_add(1);
            Outcome::Intact
        };
        metrics::counter!(VERIFICATIONS_METRIC, "outcome" => outcome.as_str()).increment(1);
        check.unread.map_or(Ok(()), Err)
    }
}
