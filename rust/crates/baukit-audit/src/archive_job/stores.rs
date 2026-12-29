use std::{ops::Range, time::Instant};

use baukit_core::clock::Clock;
use baukit_telemetry::tracing;
use bytes::Bytes;
use uuid::Uuid;

use super::{AuditArchiveError, SegmentKind, SegmentObject, SegmentPart, segment::object_key};
use crate::{ArchiveDigest, ArchiveError, ArchiveStore};

/// Where the archive writes its objects.
#[derive(Clone, Debug)]
pub enum ArchiveStores<S> {
    /// One store. Billing entries stay in PostgreSQL.
    One(S),
    /// Two stores that share no bucket. Every object goes to both and is read back from both. Billing
    /// entries leave PostgreSQL only this way.
    Two { first: S, second: S },
}

impl<S: ArchiveStore> ArchiveStores<S> {
    pub(super) const fn copies(&self) -> i64 {
        match self {
            Self::One(_) => 1,
            Self::Two { .. } => 2,
        }
    }

    /// Returns when every copy of every object was read back.
    pub(super) async fn write(
        &self,
        objects: &[SegmentObject],
        clock: &impl Clock,
        deadline: Instant,
    ) -> Result<(), AuditArchiveError> {
        match self {
            Self::One(store) => write_all(store, objects, clock, deadline).await,
            Self::Two { first, second } => {
                write_all(first, objects, clock, deadline).await?;
                for object in objects {
                    require_absent(second, object).await?;
                }
                write_all(second, objects, clock, deadline).await
            }
        }
    }

    /// Deletes every copy of an object. An object that is already gone is no error.
    pub(super) async fn delete(
        &self,
        kind: SegmentKind,
        segment: Uuid,
        part: SegmentPart,
    ) -> Result<(), ArchiveError> {
        let key = object_key(kind, segment, part)?;
        match self {
            Self::One(store) => store.delete(&key).await,
            Self::Two { first, second } => {
                first.delete(&key).await?;
                second.delete(&key).await
            }
        }
    }

    /// Reads an object back from every store that got one of its `copies`.
    pub(super) async fn read_copies(
        &self,
        kind: SegmentKind,
        segment: Uuid,
        part: SegmentPart,
        digest: &ArchiveDigest,
        copies: i64,
    ) -> Result<Bytes, ArchiveError> {
        let key = object_key(kind, segment, part)?;
        match self {
            Self::Two { first, second } if copies > 1 => {
                second.read_verified(&key, digest).await?;
                first.read_verified(&key, digest).await
            }
            Self::One(store) | Self::Two { first: store, .. } => {
                store.read_verified(&key, digest).await
            }
        }
    }

    /// Reads a part of the blocks of `segment`, from the second store when the first one fails.
    pub(super) async fn read_block(
        &self,
        segment: Uuid,
        range: Range<u64>,
    ) -> Result<Bytes, ArchiveError> {
        let key = object_key(SegmentKind::Activity, segment, SegmentPart::Blocks)?;
        let read = match self {
            Self::One(store) => store.read_range(&key, range).await,
            Self::Two { first, second } => match first.read_range(&key, range.clone()).await {
                Ok(part) => Ok(part),
                Err(_) => second.read_range(&key, range).await,
            },
        };
        Ok(read?.into_bytes())
    }
}

async fn write_all<S: ArchiveStore>(
    store: &S,
    objects: &[SegmentObject],
    clock: &impl Clock,
    deadline: Instant,
) -> Result<(), AuditArchiveError> {
    for object in objects {
        if clock.instant() >= deadline {
            return Err(AuditArchiveError::Overdue);
        }
        let put = store.put(&object.key, object.body.clone()).await;
        let read = store.read_verified(&object.key, &object.digest).await;
        if let Err(unread) = read {
            return Err(put.err().unwrap_or(unread).into());
        }
    }
    Ok(())
}

/// The first store has the object by now, so a second store that has it too is the same one.
async fn require_absent<S: ArchiveStore>(
    second: &S,
    object: &SegmentObject,
) -> Result<(), AuditArchiveError> {
    match second.read_range(&object.key, 0..1).await {
        Err(ArchiveError::NotFound) => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => {
            tracing::error!(message = "both archive stores are the same");
            Err(AuditArchiveError::SameStore)
        }
    }
}

#[cfg(test)]
#[path = "stores_tests.rs"]
mod tests;
