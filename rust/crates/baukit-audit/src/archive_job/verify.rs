use baukit_core::error_text::error_without_values;
use baukit_telemetry::tracing;
use bytes::Bytes;
use thiserror::Error;

use super::{
    ArchiveStores, AuditArchiveError, ChainSegment, SegmentError, SegmentKind, SegmentPart,
    chain_run::ChainKey,
    postgres_verify::{ArchivedChain, StoredSegment, VerifyTables},
};
use crate::{ArchiveError, ArchiveStore, ChainBreak, ChainHead, ChainVerifier};

/// What one call of [`AuditArchive::verify_chains`](crate::AuditArchive::verify_chains) found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VerifiedArchives {
    pub intact: u64,
    pub broken: u64,
    /// Chains without a break in what could be read, but with a copy in a store that is not configured.
    pub out_of_reach: u64,
}

/// The state of the archive of one chain.
#[derive(Debug)]
pub(super) enum Verified {
    Intact,
    OutOfReach,
    Broken(ArchiveBreak),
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
pub(super) struct ArchiveVerification<'a, S> {
    pub(super) tables: VerifyTables,
    pub(super) stores: &'a ArchiveStores<S>,
}

impl<S: ArchiveStore> ArchiveVerification<'_, S> {
    pub(super) async fn run(&self) -> Result<VerifiedArchives, AuditArchiveError> {
        let mut found = VerifiedArchives::default();
        let mut unread = None;
        let mut after: Option<ChainKey> = None;
        loop {
            let chains = self.tables.chains(after.as_ref()).await?;
            let Some(last) = chains.last().cloned() else {
                break;
            };
            for key in &chains {
                match self.verify(key).await {
                    Ok(Verified::Intact) => found.intact = found.intact.saturating_add(1),
                    Ok(Verified::OutOfReach) => {
                        found.out_of_reach = found.out_of_reach.saturating_add(1);
                    }
                    Ok(Verified::Broken(reason)) => {
                        found.broken = found.broken.saturating_add(1);
                        tracing::error!(message = "audit archive broken", chain = key.chain.as_str(), reason = %reason);
                        tracing::debug!(message = "audit archive broken for tenant", tenant = %key.tenant);
                    }
                    Err(error) if error.stops_the_job() => return Err(error),
                    Err(error) => {
                        tracing::warn!(
                            message = "audit archive verification failed",
                            error = error_without_values(&error)
                        );
                        unread.get_or_insert(error);
                    }
                }
            }
            after = Some(last);
        }
        if found.out_of_reach > 0 {
            tracing::warn!(
                message = "the archive of a chain has a copy in a store that is not configured",
                chains = found.out_of_reach
            );
        }
        unread.map_or(Ok(found), Err)
    }

    /// Checks the archive of the chain. A run or a cleanup can change it during the walk, so a break counts
    /// only when the rows are still the same.
    pub(super) async fn verify(&self, key: &ChainKey) -> Result<Verified, AuditArchiveError> {
        let mut archived = self.tables.archived(key).await?;
        while let Some(chain) = archived {
            let reason = match self.walk(key, &chain).await {
                Ok(()) if self.reaches(&chain) => return Ok(Verified::Intact),
                Ok(()) => return Ok(Verified::OutOfReach),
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

    async fn walk(&self, key: &ChainKey, chain: &ArchivedChain) -> Result<(), Fault> {
        linked(chain).map_err(|broken| Fault::Break(broken.into()))?;
        for stored in &chain.segments {
            let Some(segment) = self.read(key, stored).await? else {
                continue;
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
        }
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

fn object_fault(part: SegmentPart, error: ArchiveError) -> Fault {
    match error {
        ArchiveError::NotFound
        | ArchiveError::OutOfRange
        | ArchiveError::Incomplete { .. }
        | ArchiveError::DigestMismatch => Fault::Break(ArchiveBreak::Object {
            part: part.as_str(),
        }),
        other => Fault::Error(other.into()),
    }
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
