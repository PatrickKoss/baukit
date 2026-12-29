use std::time::Instant;

use baukit_core::clock::Clock;
use baukit_telemetry::tracing;

use super::{AuditArchiveError, SegmentObject};
use crate::{ArchiveError, ArchiveStore};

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
