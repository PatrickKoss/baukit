use baukit_core::{
    clock::{Clock, SystemClock},
    error_text::error_without_values,
};
use baukit_telemetry::tracing;
use jiff::{SignedDuration, Timestamp};
use sqlx::PgPool;

use super::{
    ArchiveStores, AuditArchiveError,
    budget::Budget,
    chain_run::{ChainKey, ChainOutcome, archive_batch},
    cleanup::{Cleanup, RemovedFromArchive},
    limits::{ARCHIVE_TIME, BATCH_ROWS, DUE_DAYS},
    ownership::Ownership,
    partial::{Partial, StoreFailures},
    postgres::ArchiveTables,
    postgres_cleanup::CleanupTables,
    postgres_ownership::OwnerTable,
    postgres_verify::VerifyTables,
    trace,
    verify::{ArchiveVerification, VerifiedArchives},
};
use crate::{ArchiveStore, AuditChain, RetentionPolicy};

/// Moves entries that are older than three months from PostgreSQL into an archive store.
#[derive(Clone, Debug)]
pub struct AuditArchive<S, C = SystemClock> {
    tables: ArchiveTables,
    stores: ArchiveStores<S>,
    policy: RetentionPolicy,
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
    /// Chains whose first entry has a time more than a day ahead. They are not due before that time.
    pub in_future: u64,
    /// The time of the call was over before every chain that is due had its turn.
    pub unfinished: bool,
}

impl<S: ArchiveStore> AuditArchive<S> {
    /// # Errors
    ///
    /// [`AuditArchiveError::MissingMigration`] without the tables of
    /// [`POSTGRES_ARCHIVE_MIGRATION_SQL`](crate::POSTGRES_ARCHIVE_MIGRATION_SQL),
    /// [`AuditArchiveError::RetentionTooShort`] when `policy` lets an entry expire before the archive
    /// takes it, [`AuditArchiveError::MissingRight`] when the login lacks one,
    /// [`AuditArchiveError::SameStore`] when both stores have one id, and [`AuditArchiveError::Audit`] when
    /// the database fails.
    pub async fn open(
        pool: PgPool,
        stores: ArchiveStores<S>,
        policy: &RetentionPolicy,
    ) -> Result<Self, AuditArchiveError> {
        stores.require_two_ids()?;
        if policy.shortest() <= SignedDuration::from_hours(i64::from(DUE_DAYS).saturating_mul(24)) {
            return Err(AuditArchiveError::RetentionTooShort(DUE_DAYS));
        }
        Ok(Self {
            tables: ArchiveTables::open(pool).await?,
            stores,
            policy: *policy,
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
            policy: self.policy,
            clock,
        }
    }

    /// Archives the chains that are due, the oldest entry first, until none is left or two minutes are
    /// over. An error in one chain does not stop the others. After three failures of a store in a row the call
    /// ends, because the store then fails for every chain.
    ///
    /// # Errors
    ///
    /// [`AuditArchiveError`] when a store or the database fails, also when the other chains went on. Nothing is
    /// done when a store does not keep a taken name, does not belong to this database or has to wait because
    /// the database moved.
    pub async fn archive_chains(&self) -> Result<ArchivedChains, AuditArchiveError> {
        self.archive_chains_partly().await?.into_result()
    }

    pub(super) async fn archive_chains_partly(
        &self,
    ) -> Result<Partial<ArchivedChains>, AuditArchiveError> {
        self.ownership().start().await?;
        let budget = Budget::new(&self.clock, ARCHIVE_TIME);
        let mut result = Partial::whole(ArchivedChains::default());
        let done = &mut result.done;
        let mut skipped = Vec::new();
        let mut failures = StoreFailures::default();
        trace::run_started();
        loop {
            let due = self.tables.oldest_due(self.chains(), &skipped).await?;
            let Some((text, chain)) = due else {
                trace::nothing_due();
                break;
            };
            if budget.is_over() {
                done.unfinished = true;
                break;
            }
            match self.archive_chain(chain, &text).await {
                Ok(ChainOutcome::Stored(entries)) => {
                    done.segments = done.segments.saturating_add(1);
                    done.entries = done.entries.saturating_add(entries);
                    failures.passed();
                    trace::chain_archived(&text);
                }
                Ok(ChainOutcome::Busy | ChainOutcome::Nothing | ChainOutcome::Changed) => {
                    done.skipped = done.skipped.saturating_add(1);
                    skipped.push(text);
                }
                Err(error) if error.stops_the_job() => return Err(error),
                Err(error) => {
                    tracing::error!(
                        message = "a chain of the audit log could not be archived",
                        chain = chain.as_str(),
                        error = error_without_values(&error)
                    );
                    self.tables.hold_back(&text).await?;
                    done.held_back = done.held_back.saturating_add(1);
                    let give_up = failures.add(&error);
                    if error.is_store_failure() {
                        trace::chain_failed(&text, give_up);
                        result.error.get_or_insert(error);
                    }
                    if give_up {
                        break;
                    }
                }
            }
        }
        done.in_future = self.tables.in_future().await?.unsigned_abs();
        if done.in_future > 0 {
            tracing::error!(
                message =
                    "a chain of the audit log begins with a time in the future and is never due",
                chains = done.in_future
            );
        }
        Ok(result)
    }

    async fn archive_chain(
        &self,
        chain: AuditChain,
        text: &str,
    ) -> Result<ChainOutcome, AuditArchiveError> {
        let key = ChainKey::parse(chain, text)?;
        archive_batch(&self.tables, &self.stores, &self.clock, &key, BATCH_ROWS).await
    }

    fn ownership(&self) -> Ownership<'_, S> {
        Ownership::new(OwnerTable::new(self.tables.pool().clone()), &self.stores)
    }

    fn cleanup(&self) -> Cleanup<'_, S, C> {
        Cleanup {
            tables: CleanupTables::new(self.tables.pool().clone()),
            stores: &self.stores,
            policy: self.policy,
            clock: &self.clock,
        }
    }

    /// The age in seconds of the longest wait of an object that may be deleted, zero when none waits.
    pub(super) async fn oldest_held_age(&self) -> Result<f64, AuditArchiveError> {
        self.cleanup().oldest_held_age().await
    }

    /// Deletes what expired from the archives of both logs, and what crashed runs left there. A payload goes
    /// with its class, a segment of a chain when all its payloads are gone and it is the first one, and a
    /// segment of the activity log 400 days after its last entry.
    ///
    /// The payloads and the segments get a minute each. A store that refuses to delete an object does not stop
    /// the others. Its row stays, and the next call tries again. A segment with a copy in a store that is not
    /// configured stays as it is.
    ///
    /// # Errors
    ///
    /// [`AuditArchiveError`] when the database fails, or when a store cannot be claimed like in
    /// [`Self::archive_chains`]. The next call goes on from there.
    pub async fn remove_expired(&self) -> Result<RemovedFromArchive, AuditArchiveError> {
        self.ownership().start().await?;
        self.cleanup().run().await
    }

    /// Reads the objects of the archived chains back and checks that the entries link up from the first
    /// archived one to the first entry row. It starts with the chain whose last check is the oldest and ends
    /// after two minutes. The next call then goes on, also in the middle of a chain. A chain that could not be
    /// read last time comes after the others. The result counts every chain by its last finished check.
    /// [`ChainVerification`](crate::ChainVerification) checks the rest of the chain. A broken chain is a result
    /// and not an error, and so is a copy in a store that is not
    /// configured. An object that the cleanup is deleting is not missing.
    ///
    /// Each segment of the activity log is read back too, once in 30 days and for at most 30 seconds in a call.
    /// Only its digest is checked, because the blocks are sealed.
    ///
    /// # Errors
    ///
    /// [`AuditArchiveError`] when a store or the database fails, or when an object has a later format. The
    /// other chains are checked, unless a store fails three times in a row.
    pub async fn verify_chains(&self) -> Result<VerifiedArchives, AuditArchiveError> {
        self.verification().run(None).await?.into_result()
    }

    /// Like [`Self::verify_chains`], without the chains that a check since `start` has finished.
    pub(super) async fn verify_chains_since(
        &self,
        start: Timestamp,
    ) -> Result<Partial<VerifiedArchives>, AuditArchiveError> {
        self.verification().run(Some(start)).await
    }

    fn verification(&self) -> ArchiveVerification<'_, S, C> {
        ArchiveVerification {
            tables: VerifyTables::new(&self.tables),
            stores: &self.stores,
            clock: &self.clock,
        }
    }

    /// The age in seconds of the oldest entry that is due, also of a chain that waits after an error.
    pub(super) async fn oldest_due_age(&self) -> Result<Option<f64>, AuditArchiveError> {
        self.tables.oldest_due_age(self.chains()).await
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

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;

#[cfg(all(test, feature = "trace-validation"))]
mod trace_tests;
