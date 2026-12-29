use baukit_core::{clock::Clock, error_text::error_without_values};
use baukit_telemetry::tracing;
use bytes::Bytes;
use jiff::Timestamp;
use jiff_sqlx::Timestamp as SqlxTimestamp;
use thiserror::Error;

use super::{
    ArchiveStores, AuditArchiveError, ChainSegment, SegmentError, SegmentKind, SegmentPart,
    budget::Budget,
    chain_run::ChainKey,
    limits::VERIFY_TIME,
    partial::{Partial, StoreFailures},
    postgres_verify::{ArchivedChain, StoredSegment, UncheckedChain, VerifyTables},
};
use crate::{ArchiveError, ArchiveStore, ChainBreak, ChainHead, ChainVerifier, postgres::to_i64};

/// The chains with an archive by the result of their last finished check, from
/// [`AuditArchive::verify_chains`](crate::AuditArchive::verify_chains).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VerifiedArchives {
    pub intact: u64,
    pub broken: u64,
    /// Chains without a break in what could be read, but with a copy in a store that is not configured.
    pub out_of_reach: u64,
    /// Chains that no call has read to the end yet.
    pub unchecked: u64,
    /// Chains that the last check could not read, because a store or the database failed. Each one also counts
    /// by its last finished check.
    pub unread: u64,
    /// Segments of the activity log whose object was missing or changed at the last check.
    pub broken_activity: u64,
    /// The time of the call was over before every chain had its turn. The next call goes on.
    pub unfinished: bool,
}

/// The state of the archive of one chain.
#[derive(Debug)]
pub(super) enum Verified {
    Intact,
    OutOfReach,
    Broken(ArchiveBreak),
    /// The time was over behind this entry.
    Paused(i64),
}

/// Why the archive of a chain does not hold what its rows say.
#[derive(Debug, Error)]
pub(super) enum ArchiveBreak {
    #[error("the object {part} of a segment is missing or changed")]
    Object { part: &'static str },
    #[error("a segment without its headers")]
    NoHeaders,
    #[error(transparent)]
    Segment(SegmentError),
    #[error(transparent)]
    Chain(#[from] ChainBreak),
}

enum Fault {
    Break(ArchiveBreak),
    Error(AuditArchiveError),
}

/// Walks the archived entries of each chain up to the first entry row.
pub(super) struct ArchiveVerification<'a, S, C> {
    pub(super) tables: VerifyTables,
    pub(super) stores: &'a ArchiveStores<S>,
    pub(super) clock: &'a C,
}

impl<S: ArchiveStore, C: Clock> ArchiveVerification<'_, S, C> {
    /// Checks the chains that no check since `start` has finished, or all of them without a start.
    pub(super) async fn run(
        &self,
        start: Option<Timestamp>,
    ) -> Result<Partial<VerifiedArchives>, AuditArchiveError> {
        let budget = Budget::new(self.clock, VERIFY_TIME);
        let start = self.tables.start_of_pass(start).await?;
        let mut error = None;
        let mut failures = StoreFailures::default();
        let mut unread = Vec::new();
        let mut unfinished = false;
        'pass: loop {
            let chains = self.tables.unchecked(start, &unread).await?;
            if chains.is_empty() {
                break;
            }
            for chain in chains {
                if budget.is_over() {
                    unfinished = true;
                    break 'pass;
                }
                match self.check(&chain, start, &budget).await {
                    Ok(true) => failures.passed(),
                    Ok(false) => {
                        unfinished = true;
                        break 'pass;
                    }
                    Err(failed) => {
                        tracing::warn!(
                            message = "audit archive verification failed",
                            error = error_without_values(&failed)
                        );
                        self.tables.fail_check(&chain.text).await?;
                        unread.push(chain.text);
                        let give_up = failures.add(&failed);
                        error.get_or_insert(failed);
                        if give_up {
                            break 'pass;
                        }
                    }
                }
            }
        }
        if let Some(failed) = self.check_activity(start).await? {
            error.get_or_insert(failed);
        }
        let found = self.tables.results().await?;
        if found.out_of_reach > 0 {
            tracing::warn!(
                message = "the archive of a chain has a copy in a store that is not configured",
                chains = found.out_of_reach
            );
        }
        let done = VerifiedArchives {
            unfinished,
            ..found
        };
        Ok(Partial { done, error })
    }

    /// Verifies the chain and records the result. Returns `false` when the time was over before the end of the
    /// chain.
    async fn check(
        &self,
        chain: &UncheckedChain,
        start: SqlxTimestamp,
        budget: &Budget<'_, C>,
    ) -> Result<bool, AuditArchiveError> {
        let key = &ChainKey::parse(chain.chain, &chain.text)?;
        let result = match self.verify(key, chain.checked_to, budget).await? {
            Verified::Intact => "intact",
            Verified::OutOfReach => "out_of_reach",
            Verified::Broken(reason) => {
                tracing::error!(message = "audit archive broken", chain = key.chain.as_str(), reason = %reason);
                tracing::debug!(message = "audit archive broken for tenant", tenant = %key.tenant);
                "broken"
            }
            Verified::Paused(checked_to) => {
                self.tables.pause_check(key, checked_to).await?;
                return Ok(false);
            }
        };
        self.tables.finish_check(key, start, result).await?;
        Ok(true)
    }

    /// Checks the archive of the chain. A run or a cleanup can change it during the walk, so a break counts
    /// only when the rows are still the same.
    async fn verify(
        &self,
        key: &ChainKey,
        checked_to: Option<i64>,
        budget: &Budget<'_, C>,
    ) -> Result<Verified, AuditArchiveError> {
        let mut archived = self.tables.archived(key).await?;
        while let Some(chain) = archived {
            let reason = match self.walk(key, &chain, checked_to, budget).await {
                Ok(Some(paused)) => return Ok(Verified::Paused(paused)),
                Ok(None) if self.reaches(&chain) => return Ok(Verified::Intact),
                Ok(None) => return Ok(Verified::OutOfReach),
                Err(Fault::Error(error)) => return Err(error),
                Err(Fault::Break(reason)) => reason,
            };
            archived = self.tables.archived(key).await?;
            if archived.as_ref() == Some(&chain) {
                return Ok(Verified::Broken(reason));
            }
        }
        Ok(Verified::Intact)
    }

    fn reaches(&self, chain: &ArchivedChain) -> bool {
        let mut segments = chain.segments.iter();
        segments.all(|stored| self.stores.reach(&stored.stores))
    }

    /// Reads the segments behind `checked_to`, at least one. Returns the last entry it read when the time was
    /// over before the last segment.
    async fn walk(
        &self,
        key: &ChainKey,
        chain: &ArchivedChain,
        checked_to: Option<i64>,
        budget: &Budget<'_, C>,
    ) -> Result<Option<i64>, Fault> {
        linked(chain).map_err(|broken| Fault::Break(broken.into()))?;
        let mut read_to = None;
        for stored in &chain.segments {
            let last = to_i64(stored.bounds.seq).map_err(|error| Fault::Error(error.into()))?;
            if checked_to.is_some_and(|checked_to| last <= checked_to) {
                continue;
            }
            if read_to.is_some() && budget.is_over() {
                return Ok(read_to);
            }
            self.check_segment(key, stored).await?;
            read_to = Some(last);
        }
        Ok(None)
    }

    async fn check_segment(&self, key: &ChainKey, stored: &StoredSegment) -> Result<(), Fault> {
        let Some(segment) = self.read(key, stored).await? else {
            return Ok(());
        };
        if segment.id() != stored.id {
            return Err(Fault::Break(ArchiveBreak::Object { part: "headers" }));
        }
        let mut verifier = ChainVerifier::new(&key.tenant, key.chain, &stored.bounds);
        for entry in segment.entries() {
            verifier
                .check(entry)
                .map_err(|error| segment_fault(error.into()))?;
        }
        verifier
            .finish(&stored.bounds)
            .map_err(|broken| Fault::Break(broken.into()))?;
        Ok(())
    }

    /// `None` when no store with a copy is configured.
    async fn read(
        &self,
        key: &ChainKey,
        stored: &StoredSegment,
    ) -> Result<Option<ChainSegment>, Fault> {
        let mut bodies: Vec<Bytes> = Vec::new();
        for (part, digest) in &stored.objects {
            let kind = SegmentKind::Chain(key.chain);
            let read = self
                .stores
                .read_copies(kind, stored.id, *part, digest, &stored.stores)
                .await;
            let Some(body) = read.map_err(|error| object_fault(*part, error))? else {
                return Ok(None);
            };
            bodies.push(body);
        }
        let Some((headers, payloads)) = bodies.split_first() else {
            return Err(Fault::Break(ArchiveBreak::NoHeaders));
        };
        ChainSegment::decode(headers, payloads.iter().map(AsRef::as_ref))
            .map(Some)
            .map_err(segment_fault)
    }
}

/// Checks from the rows alone that the segments follow each other from the start of the archive to the
/// first entry row. So a segment that cannot be read hides no gap.
fn linked(chain: &ArchivedChain) -> Result<(), ChainBreak> {
    let mut expected = chain.bounds.anchor_seq;
    let mut prev_hash = chain.bounds.anchor_prev_hash;
    for ChainHead {
        seq,
        hash,
        anchor_seq: first,
        anchor_prev_hash,
    } in chain.segments.iter().map(|stored| &stored.bounds)
    {
        if *first != expected {
            return Err(ChainBreak::Gap {
                seq: *first,
                expected,
            });
        }
        if *anchor_prev_hash != prev_hash {
            return Err(ChainBreak::PrevHash { seq: *first });
        }
        expected = seq.saturating_add(1);
        prev_hash = *hash;
    }
    let last_seq = expected.saturating_sub(1);
    if last_seq != chain.bounds.seq || prev_hash != chain.bounds.hash {
        return Err(ChainBreak::Head {
            head_seq: chain.bounds.seq,
            last_seq,
        });
    }
    Ok(())
}

/// Whether the store answered and the object is not the one of its row.
pub(super) const fn is_lost(error: &ArchiveError) -> bool {
    matches!(
        error,
        ArchiveError::NotFound
            | ArchiveError::OutOfRange
            | ArchiveError::Incomplete { .. }
            | ArchiveError::DigestMismatch
    )
}

fn object_fault(part: SegmentPart, error: ArchiveError) -> Fault {
    if is_lost(&error) {
        return Fault::Break(ArchiveBreak::Object {
            part: part.as_str(),
        });
    }
    Fault::Error(error.into())
}

fn segment_fault(error: SegmentError) -> Fault {
    match error {
        SegmentError::Break(_) | SegmentError::Malformed(_) => {
            Fault::Break(ArchiveBreak::Segment(error))
        }
        other => Fault::Error(other.into()),
    }
}

#[cfg(test)]
#[path = "verify_tests.rs"]
mod tests;
