use baukit_core::{
    clock::{Clock, SystemClock},
    error_text::error_without_values,
};
use baukit_telemetry::tracing;
use jiff::SignedDuration;
use sqlx::PgPool;

use super::{
    ArchiveStores, AuditArchiveError,
    chain_run::{ChainOutcome, archive_batch},
    limits::{BATCH_ROWS, DUE_DAYS, MAX_SEGMENTS},
    postgres::ArchiveTables,
};
use crate::{ArchiveStore, AuditChain, RetentionPolicy};

/// Moves entries that are older than three months from PostgreSQL into an archive store.
#[derive(Clone, Debug)]
pub struct AuditArchive<S, C = SystemClock> {
    tables: ArchiveTables,
    stores: ArchiveStores<S>,
    clock: C,
}

/// What one call of [`AuditArchive::archive_chains`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArchivedChains {
    pub segments: u64,
    pub entries: u64,
    /// Chains that another run works on, or that retention changed meanwhile.
    pub skipped: u64,
    /// Chains with an error, which wait a day before the next run. A broken chain is one of them.
    pub held_back: u64,
}

impl<S: ArchiveStore> AuditArchive<S> {
    /// # Errors
    ///
    /// [`AuditArchiveError::MissingMigration`] without the tables of
    /// [`POSTGRES_ARCHIVE_MIGRATION_SQL`](crate::POSTGRES_ARCHIVE_MIGRATION_SQL),
    /// [`AuditArchiveError::RetentionTooShort`] when `policy` lets an entry expire before the archive
    /// takes it, and [`AuditArchiveError::Audit`] when the database fails.
    pub async fn open(
        pool: PgPool,
        stores: ArchiveStores<S>,
        policy: &RetentionPolicy,
    ) -> Result<Self, AuditArchiveError> {
        if policy.shortest() <= SignedDuration::from_hours(i64::from(DUE_DAYS).saturating_mul(24)) {
            return Err(AuditArchiveError::RetentionTooShort(DUE_DAYS));
        }
        Ok(Self {
            tables: ArchiveTables::open(pool).await?,
            stores,
            clock: SystemClock,
        })
    }
}

impl<S: ArchiveStore, C: Clock> AuditArchive<S, C> {
    /// Replaces the clock that times the deadline of a run.
    #[must_use]
    pub fn with_clock<D: Clock>(self, clock: D) -> AuditArchive<S, D> {
        AuditArchive {
            tables: self.tables,
            stores: self.stores,
            clock,
        }
    }

    /// Archives the chains that are due, the oldest entry first, up to a fixed number of segments. An
    /// error in one chain does not stop the others.
    ///
    /// # Errors
    ///
    /// [`AuditArchiveError`] when a store or the database fails, or when both stores are the same.
    pub async fn archive_chains(&self) -> Result<ArchivedChains, AuditArchiveError> {
        let mut done = ArchivedChains::default();
        let mut skipped = Vec::new();
        for _ in 0..MAX_SEGMENTS {
            let Some(key) = self.tables.oldest_due(self.chains(), &skipped).await? else {
                break;
            };
            match archive_batch(&self.tables, &self.stores, &self.clock, &key, BATCH_ROWS).await {
                Ok(ChainOutcome::Stored(entries)) => {
                    done.segments = done.segments.saturating_add(1);
                    done.entries = done.entries.saturating_add(entries);
                }
                Ok(ChainOutcome::Busy | ChainOutcome::Nothing | ChainOutcome::Changed) => {
                    done.skipped = done.skipped.saturating_add(1);
                    skipped.push(key.text());
                }
                Err(error) if error.stops_the_job() => return Err(error),
                Err(error) => {
                    tracing::error!(
                        message = "a chain of the audit log could not be archived",
                        chain = key.chain.as_str(),
                        error = error_without_values(&error)
                    );
                    self.tables.hold_back(&key).await?;
                    done.held_back = done.held_back.saturating_add(1);
                }
            }
        }
        Ok(done)
    }

    const fn chains(&self) -> &'static [AuditChain] {
        match self.stores {
            ArchiveStores::One(_) => &[AuditChain::Main, AuditChain::Consent],
            ArchiveStores::Two { .. } => {
                &[AuditChain::Main, AuditChain::Consent, AuditChain::Billing]
            }
        }
    }
}
