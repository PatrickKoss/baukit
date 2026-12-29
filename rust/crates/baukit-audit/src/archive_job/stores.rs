use std::{ops::Range, time::Instant};

use baukit_core::clock::Clock;
use baukit_telemetry::tracing;
use bytes::Bytes;
use uuid::Uuid;

use super::{
    AuditArchiveError, SegmentKind, SegmentObject, SegmentPart, StoreId, segment::object_key,
};
use crate::{ArchiveDigest, ArchiveError, ArchiveStore};

/// One store and the id that the segments keep for it.
#[derive(Clone, Debug)]
pub struct NamedStore<S> {
    pub id: StoreId,
    pub store: S,
}

/// Where the archive writes its objects.
#[derive(Clone, Debug)]
pub enum ArchiveStores<S> {
    /// One store. Billing entries stay in PostgreSQL.
    One(NamedStore<S>),
    /// Two stores that share no bucket. Every object goes to both and is read back from both. Billing
    /// entries leave PostgreSQL only this way.
    Two {
        first: NamedStore<S>,
        second: NamedStore<S>,
    },
}

impl<S: ArchiveStore> ArchiveStores<S> {
    pub(super) fn require_two_ids(&self) -> Result<(), AuditArchiveError> {
        match self {
            Self::Two { first, second } if first.id == second.id => {
                Err(AuditArchiveError::SameStore)
            }
            Self::One(_) | Self::Two { .. } => Ok(()),
        }
    }

    /// The ids that a new segment keeps.
    pub(super) fn ids(&self) -> Vec<String> {
        self.all()
            .map(|named| named.id.as_str().to_owned())
            .collect()
    }

    pub(super) fn all(&self) -> impl Iterator<Item = &NamedStore<S>> {
        let (first, second) = match self {
            Self::One(only) => (only, None),
            Self::Two { first, second } => (first, Some(second)),
        };
        [first].into_iter().chain(second)
    }

    /// Whether every store of `ids` is configured.
    pub(super) fn reach(&self, ids: &[String]) -> bool {
        ids.iter().all(|id| self.store(id).is_some())
    }

    fn store(&self, id: &str) -> Option<&S> {
        self.all()
            .find(|named| named.id.as_str() == id)
            .map(|named| &named.store)
    }

    /// Returns when every copy of every object was read back.
    pub(super) async fn write(
        &self,
        objects: &[SegmentObject],
        clock: &impl Clock,
        deadline: Instant,
    ) -> Result<(), AuditArchiveError> {
        match self {
            Self::One(only) => write_all(&only.store, objects, clock, deadline).await,
            Self::Two { first, second } => {
                write_all(&first.store, objects, clock, deadline).await?;
                for object in objects {
                    require_absent(&second.store, object).await?;
                }
                write_all(&second.store, objects, clock, deadline).await
            }
        }
    }

    /// Deletes the copies of an object in the stores `ids`. A copy that is already gone is no error, and one
    /// that a store refuses to delete does not keep the others.
    pub(super) async fn delete(
        &self,
        kind: SegmentKind,
        segment: Uuid,
        part: SegmentPart,
        ids: &[String],
    ) -> Result<(), AuditArchiveError> {
        let key = object_key(kind, segment, part)?;
        let mut refused = None;
        for id in ids {
            let store = self.store(id).ok_or(AuditArchiveError::UnknownStore)?;
            if let Err(error) = store.delete(&key).await {
                refused.get_or_insert(error);
            }
        }
        refused.map_or(Ok(()), |error| Err(error.into()))
    }

    /// Reads an object back from every configured store of `ids`. `None` when none of them is configured.
    pub(super) async fn read_copies(
        &self,
        kind: SegmentKind,
        segment: Uuid,
        part: SegmentPart,
        digest: &ArchiveDigest,
        ids: &[String],
    ) -> Result<Option<Bytes>, ArchiveError> {
        let key = object_key(kind, segment, part)?;
        let mut copy = None;
        for store in ids.iter().filter_map(|id| self.store(id)) {
            copy = Some(store.read_verified(&key, digest).await?);
        }
        Ok(copy)
    }

    /// Reads a part of the blocks of `segment` from the first of its stores that has it.
    pub(super) async fn read_block(
        &self,
        segment: Uuid,
        range: Range<u64>,
        ids: &[String],
    ) -> Result<Bytes, AuditArchiveError> {
        let key = object_key(SegmentKind::Activity, segment, SegmentPart::Blocks)?;
        let mut failed = AuditArchiveError::UnknownStore;
        for store in ids.iter().filter_map(|id| self.store(id)) {
            match store.read_range(&key, range.clone()).await {
                Ok(part) => return Ok(part.into_bytes()),
                Err(error) => failed = error.into(),
            }
        }
        Err(failed)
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
