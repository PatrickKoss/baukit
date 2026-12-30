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
/// Stays from the time before the first claim goes, for a copy that was taken before it was made.
const CLAIMED: &str = "owner/claimed";
/// How often a claim starts again because another worker of the same database claims too.
const MAX_ROUNDS: u32 = 10;
/// How many old claims one claim deletes.
const MAX_FORGOTTEN: usize = 10;

/// Proves that this database, and no copy of it, uses the stores.
///
/// Each claim puts an object with the next number and a value that only this process knows. The names of the
/// claims are never used twice, and a claim goes only after the one before it. So a copy of the database finds
/// its last claim gone or the next name taken.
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

    /// Returns after a claim whose value this call made. A value that was in the row already may be in a copy
    /// of the database too, so it only completes the claim of a run that crashed.
    async fn claim_store(&self, named: &NamedStore<S>) -> Result<(), AuditArchiveError> {
        let id = named.id.as_str();
        let mut fresh = None;
        trace::claim_started();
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
            let made = put.is_ok();
            let found = held(&named.store, &next, value).await?;
            trace::next_checked(found);
            let taken = match found {
                Held::Own => self.lost_last(named, &binding).await?,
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
                if made && now.number > binding.number.saturating_add(1) {
                    named.store.delete(&next).await?;
                }
                continue;
            }
            if self.table.record(id, binding.number, value).await? {
                trace::claim_recorded(binding.number.saturating_add(1));
                self.forget_old(named).await?;
                trace::claimed(fresh == Some(value));
                if fresh == Some(value) {
                    return Ok(());
                }
            }
        }
        Err(AuditArchiveError::Overdue)
    }

    /// Why the last claim of this database no longer counts. The check comes after the put of the next claim,
    /// because a copy that went on deletes the last claim before the next one.
    async fn lost_last(
        &self,
        named: &NamedStore<S>,
        binding: &Binding,
    ) -> Result<Option<&'static str>, AuditArchiveError> {
        let Some(value) = binding.value else {
            let claimed = held(&named.store, &ArchiveKey::new(CLAIMED)?, binding.owner).await?;
            trace::marker_checked(claimed);
            return Ok((claimed != Held::Nothing).then_some("this database claimed it before"));
        };
        let last = claim_key(binding.number)?;
        let found = held(&named.store, &last, value).await?;
        trace::last_checked(found);
        Ok(match found {
            Held::Own => None,
            Held::Other | Held::Nothing => Some("the last claim of this database is gone"),
        })
    }

    /// Deletes the claims before the last one, the oldest first. One that stays, as under an object lock, keeps
    /// the later ones, so a copy always finds the next name taken.
    async fn forget_old(&self, named: &NamedStore<S>) -> Result<(), AuditArchiveError> {
        let id = named.id.as_str();
        let binding = self.table.load(id).await?;
        let first = binding.forgotten_to.saturating_add(1);
        if binding.forgotten_to == 0 && !self.mark_claimed(named, binding.owner).await {
            return Ok(());
        }
        for number in (first..binding.number).take(MAX_FORGOTTEN) {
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

    async fn mark_claimed(&self, named: &NamedStore<S>, owner: Uuid) -> bool {
        let Ok(key) = ArchiveKey::new(CLAIMED) else {
            return false;
        };
        let made = matches!(
            put(&named.store, &key, owner).await,
            Ok(()) | Err(ArchiveError::AlreadyExists)
        );
        trace::marked(made);
        made
    }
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
