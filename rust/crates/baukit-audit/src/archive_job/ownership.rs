//! Keeps a store to one database, so a copy of the database never deletes what the original still needs.

use baukit_telemetry::tracing;
use bytes::Bytes;
use uuid::Uuid;

use super::{
    ArchiveStores, AuditArchiveError, NamedStore,
    postgres_ownership::{Binding, OwnerTable},
    trace,
};
use crate::{ArchiveDigest, ArchiveError, ArchiveKey, ArchiveStore};

const DATABASE: &str = "owner/database";
/// The claims go in blocks of this size, so a store keeps one marker for each block and few claims.
const CLAIMS_PER_BLOCK: i64 = 100;
/// How often a claim starts again because another worker of the same database claims too.
const MAX_ROUNDS: u32 = 10;
/// How many old claims one claim deletes.
const MAX_FORGOTTEN: usize = 10;

/// Proves that this database, and no copy of it, uses the stores.
///
/// Each claim puts an object with the next number and a value that only this process knows. Before the
/// first claim of a block is deleted, a marker that nothing deletes closes the block. So a copy of the database
/// finds the next name taken or the block of its last claim closed, and a late put cannot open a block again.
#[derive(Debug)]
pub(super) struct Ownership<'a, S> {
    table: OwnerTable,
    stores: &'a ArchiveStores<S>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Held {
    Own,
    Other,
    Nothing,
}

impl<'a, S: ArchiveStore> Ownership<'a, S> {
    pub(super) const fn new(table: OwnerTable, stores: &'a ArchiveStores<S>) -> Self {
        Self { table, stores }
    }

    /// Checks at the start of a run that the stores keep a taken name and belong to this database, and claims
    /// them.
    pub(super) async fn start(&self) -> Result<(), AuditArchiveError> {
        for named in self.stores.all() {
            self.require_owner(named).await?;
            self.claim_store(named).await?;
        }
        Ok(())
    }

    /// Claims the stores again. Call it directly before something is deleted.
    pub(super) async fn claim(&self) -> Result<(), AuditArchiveError> {
        for named in self.stores.all() {
            self.claim_store(named).await?;
        }
        Ok(())
    }

    /// The row of the store, unless the claims have to wait.
    async fn binding(&self, named: &NamedStore<S>) -> Result<Binding, AuditArchiveError> {
        let binding = self.table.load(named.id.as_str()).await?;
        match binding.waits_until {
            Some(until) => Err(AuditArchiveError::Waiting { until }),
            None => Ok(binding),
        }
    }

    async fn require_owner(&self, named: &NamedStore<S>) -> Result<(), AuditArchiveError> {
        let binding = self.binding(named).await?;
        let key = ArchiveKey::new(DATABASE)?;
        let mut found = held(&named.store, &key, binding.owner).await?;
        if found == Held::Nothing && !binding.bound {
            let put = put(&named.store, &key, binding.owner).await;
            found = held(&named.store, &key, binding.owner).await?;
            if found == Held::Nothing {
                return Err(put.err().unwrap_or(ArchiveError::NotFound).into());
            }
        }
        match found {
            Held::Own => {
                require_write_once(named, &key, binding.owner).await?;
                if !binding.bound {
                    self.table.bind(named.id.as_str()).await?;
                }
                Ok(())
            }
            Held::Nothing => Err(refusal(named, "it lost the object owner/database")),
            Held::Other => {
                for other in self.table.other_owners(named.id.as_str()).await? {
                    if held(&named.store, &key, other).await? == Held::Own {
                        return Err(AuditArchiveError::SameStore);
                    }
                }
                Err(refusal(named, "owner/database names another one"))
            }
        }
    }

    /// Returns after a claim whose value this call made, also when another worker of this database was first to
    /// put it into the row. A value that was in the row already may be in a copy of the database too, so it only
    /// completes the claim of a run that crashed.
    async fn claim_store(&self, named: &NamedStore<S>) -> Result<(), AuditArchiveError> {
        let id = named.id.as_str();
        let mut fresh = None;
        trace::claim_started(CLAIMS_PER_BLOCK);
        for _ in 0..MAX_ROUNDS {
            let binding = self.binding(named).await?;
            if !binding.bound {
                self.require_owner(named).await?;
                continue;
            }
            let Some(value) = binding.next_value else {
                fresh = self.table.propose(id, binding.number).await?;
                if let Some(value) = fresh {
                    trace::value_proposed(value, true);
                }
                continue;
            };
            if fresh != Some(value) {
                trace::value_proposed(value, false);
            }
            let next = claim_key(binding.number.saturating_add(1))?;
            let put = put(&named.store, &next, value).await;
            trace::claim_put(&put);
            let found = held(&named.store, &next, value).await?;
            trace::next_checked(found);
            let taken = match found {
                Held::Own => self
                    .is_closed(named, &binding)
                    .await?
                    .then_some("another copy of this database went on for many claims"),
                Held::Other => Some("another copy of this database made the next claim"),
                Held::Nothing => {
                    if let Err(error) = put
                        && !matches!(error, ArchiveError::AlreadyExists)
                    {
                        return Err(error.into());
                    }
                    Some("the claim of this run is gone")
                }
            };
            if let Some(reason) = taken {
                let now = self.table.load(id).await?;
                if now == binding {
                    return Err(refusal(named, reason));
                }
                continue;
            }
            if self.table.record(id, binding.number, value).await? {
                trace::claim_recorded(binding.number.saturating_add(1));
                self.forget_old(named).await?;
                trace::claimed(fresh == Some(value));
            }
            if fresh == Some(value) {
                return Ok(());
            }
        }
        Err(AuditArchiveError::Overdue)
    }

    /// Whether the block of the last claim of this database is closed. The check comes after the put of the next
    /// claim: while the block is open, no claim behind the last one was deleted, so that put met every claim.
    async fn is_closed(
        &self,
        named: &NamedStore<S>,
        binding: &Binding,
    ) -> Result<bool, AuditArchiveError> {
        let key = closed_key(block_end(binding.number))?;
        let closed = held(&named.store, &key, binding.owner).await? != Held::Nothing;
        trace::block_checked(closed);
        Ok(closed)
    }

    /// Deletes claims of the oldest block when the last claim lies behind that block, the oldest first. One that
    /// stays, as under an object lock, keeps the later ones.
    async fn forget_old(&self, named: &NamedStore<S>) -> Result<(), AuditArchiveError> {
        let id = named.id.as_str();
        let binding = self.table.load(id).await?;
        let oldest = binding.forgotten_to.saturating_add(1);
        let end = block_end(oldest);
        if end >= binding.number || !close_block(named, end, binding.owner).await? {
            return Ok(());
        }
        for number in (oldest..=end).take(MAX_FORGOTTEN) {
            if named.store.delete(&claim_key(number)?).await.is_err() {
                tracing::debug!(message = "an archive store keeps an old claim", number);
                return Ok(());
            }
            trace::claim_deleted(number);
            self.table.forgotten(id, number).await?;
            trace::claim_forgotten(number);
        }
        Ok(())
    }
}

/// Returns whether the store has the marker of the block that ends with claim `end`.
async fn close_block<S: ArchiveStore>(
    named: &NamedStore<S>,
    end: i64,
    owner: Uuid,
) -> Result<bool, ArchiveError> {
    let closed = matches!(
        put(&named.store, &closed_key(end)?, owner).await,
        Ok(()) | Err(ArchiveError::AlreadyExists)
    );
    trace::block_closed(closed);
    Ok(closed)
}

/// Puts an object that the store has a second time. Without a refusal no claim would exclude a copy there.
async fn require_write_once<S: ArchiveStore>(
    named: &NamedStore<S>,
    key: &ArchiveKey,
    value: Uuid,
) -> Result<(), AuditArchiveError> {
    match put(&named.store, key, value).await {
        Err(ArchiveError::AlreadyExists) => Ok(()),
        Err(error) => Err(error.into()),
        Ok(()) => Err(AuditArchiveError::ReplacesObjects(
            named.id.as_str().to_owned(),
        )),
    }
}

pub(super) fn claim_key(number: i64) -> Result<ArchiveKey, ArchiveError> {
    ArchiveKey::new(&format!("owner/run-{number}"))
}

/// The last claim of the block of `number`. A database without a claim belongs to the first block.
fn block_end(number: i64) -> i64 {
    let full_blocks = number.saturating_sub(1).max(0) / CLAIMS_PER_BLOCK;
    full_blocks
        .saturating_add(1)
        .saturating_mul(CLAIMS_PER_BLOCK)
}

fn closed_key(end: i64) -> Result<ArchiveKey, ArchiveError> {
    ArchiveKey::new(&format!("owner/closed-to-{end}"))
}

fn body_of(value: Uuid) -> Bytes {
    Bytes::from(value.to_string())
}

async fn put<S: ArchiveStore>(
    store: &S,
    key: &ArchiveKey,
    value: Uuid,
) -> Result<(), ArchiveError> {
    store.put(key, body_of(value)).await
}

async fn held<S: ArchiveStore>(
    store: &S,
    key: &ArchiveKey,
    value: Uuid,
) -> Result<Held, ArchiveError> {
    let digest = ArchiveDigest::of(&body_of(value));
    match store.read_verified(key, &digest).await {
        Ok(_) => Ok(Held::Own),
        Err(ArchiveError::DigestMismatch) => Ok(Held::Other),
        Err(ArchiveError::NotFound) => Ok(Held::Nothing),
        Err(error) => Err(error),
    }
}

fn refusal<S>(named: &NamedStore<S>, reason: &'static str) -> AuditArchiveError {
    AuditArchiveError::NotTheOwner {
        store: named.id.as_str().to_owned(),
        reason,
    }
}

#[cfg(test)]
#[path = "ownership_tests.rs"]
mod tests;

#[cfg(all(test, feature = "trace-validation"))]
mod trace_tests;
