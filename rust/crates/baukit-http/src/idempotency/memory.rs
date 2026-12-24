use std::{
    collections::{HashMap, HashSet},
    num::NonZeroU32,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use baukit_core::fake::postgres_timestamp;
use jiff::Timestamp;
use thiserror::Error;

use super::{
    ClaimError, Claimed, IdempotencyError, IdempotencyReceipts, ReceiptClaim, ReceiptRequest,
    ReceiptRetention, StoredAnswer,
    receipts::{Deadlines, Found, ReceiptId},
};

#[derive(Clone)]
struct Row {
    fingerprint: [u8; 32],
    deadlines: Deadlines,
    finished: bool,
    answer: Option<StoredAnswer>,
}

impl Row {
    fn found(&self, request: &ReceiptRequest) -> Found {
        Found {
            fingerprint_matches: self.fingerprint == request.fingerprint,
            finished: self.finished,
            expires_at: self.deadlines.expires_at,
            answer: self.answer.clone(),
        }
    }
}

#[derive(Default)]
struct State {
    rows: HashMap<ReceiptId, Row>,
    claimed: HashSet<ReceiptId>,
}

/// [`IdempotencyReceipts`] in memory, for tests of services.
///
/// Clones share the receipts. Unlike PostgreSQL it does not wait for a parallel request with the same
/// key, and answers [`IdempotencyError::InProgress`] at once.
#[derive(Clone, Default)]
pub struct MemoryIdempotencyReceipts {
    state: Arc<Mutex<State>>,
    retention: ReceiptRetention,
}

/// Why [`MemoryIdempotencyReceipts`] refused a write.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum MemoryReceiptError {
    /// The transaction holds a claim without an answer.
    #[error("an idempotency receipt was claimed and not finished")]
    Unfinished,
    /// The claim belongs to another transaction.
    #[error("the claim belongs to another transaction")]
    ForeignClaim,
}

/// The open transaction of [`MemoryIdempotencyReceipts`]. Dropping it rolls back.
pub struct MemoryReceiptTransaction {
    state: Arc<Mutex<State>>,
    writes: HashMap<ReceiptId, Row>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl MemoryReceiptTransaction {
    /// Makes the receipts of the transaction visible to others.
    ///
    /// # Errors
    ///
    /// [`MemoryReceiptError::Unfinished`] when a claim has no answer. Nothing is stored then.
    pub fn commit(mut self) -> Result<(), MemoryReceiptError> {
        if self.writes.values().any(|row| !row.finished) {
            return Err(MemoryReceiptError::Unfinished);
        }
        let mut state = lock(&self.state);
        for (id, row) in self.writes.drain() {
            state.claimed.remove(&id);
            state.rows.insert(id, row);
        }
        Ok(())
    }
}

impl Drop for MemoryReceiptTransaction {
    fn drop(&mut self) {
        let mut state = lock(&self.state);
        for id in self.writes.keys() {
            state.claimed.remove(id);
        }
    }
}

impl MemoryIdempotencyReceipts {
    /// Creates an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets how long receipts answer and refuse.
    #[must_use]
    pub const fn with_retention(mut self, retention: ReceiptRetention) -> Self {
        self.retention = retention;
        self
    }

    /// Opens a transaction.
    #[must_use]
    pub fn begin(&self) -> MemoryReceiptTransaction {
        MemoryReceiptTransaction {
            state: Arc::clone(&self.state),
            writes: HashMap::new(),
        }
    }

    /// Clears the answers that expired before `now`, up to `limit`. Returns how many.
    pub fn purge_answers(&self, now: Timestamp, limit: NonZeroU32) -> u64 {
        let now = postgres_timestamp(now);
        let mut state = lock(&self.state);
        let due = state.due(limit, |row| {
            (row.answer.is_some() && row.deadlines.expires_at <= now)
                .then_some(row.deadlines.expires_at)
        });
        for id in &due {
            if let Some(row) = state.rows.get_mut(id) {
                row.answer = None;
            }
        }
        count(&due)
    }

    /// Deletes the receipts whose key may be forgotten at `now`, up to `limit`. Returns how many.
    pub fn purge_receipts(&self, now: Timestamp, limit: NonZeroU32) -> u64 {
        let now = postgres_timestamp(now);
        let mut state = lock(&self.state);
        let due = state.due(limit, |row| {
            (row.deadlines.forget_at <= now).then_some(row.deadlines.forget_at)
        });
        for id in &due {
            state.rows.remove(id);
        }
        count(&due)
    }

    /// Deletes the receipts of `owner`. Returns how many.
    pub fn erase_owner(&self, owner: &str) -> u64 {
        let mut state = lock(&self.state);
        let before = state.rows.len();
        state.rows.retain(|id, _| id.owner != owner);
        u64::try_from(before - state.rows.len()).unwrap_or(u64::MAX)
    }

    /// Counts the receipts of `owner`, expired ones included.
    #[must_use]
    pub fn receipts_of(&self, owner: &str) -> u64 {
        let state = lock(&self.state);
        let rows = state.rows.keys().filter(|id| id.owner == owner).count();
        u64::try_from(rows).unwrap_or(u64::MAX)
    }
}

fn count(rows: &[ReceiptId]) -> u64 {
    u64::try_from(rows.len()).unwrap_or(u64::MAX)
}

impl State {
    fn due(
        &self,
        limit: NonZeroU32,
        deadline: impl Fn(&Row) -> Option<Timestamp>,
    ) -> Vec<ReceiptId> {
        let mut due: Vec<_> = self
            .rows
            .iter()
            .filter(|(id, _)| !self.claimed.contains(*id))
            .filter_map(|(id, row)| deadline(row).map(|at| (at, id)))
            .collect();
        due.sort_by_key(|(at, id)| (*at, &id.owner, &id.operation, id.key_digest));
        due.truncate(usize::try_from(limit.get()).unwrap_or(usize::MAX));
        due.into_iter().map(|(_, id)| id.clone()).collect()
    }
}

impl IdempotencyReceipts for MemoryIdempotencyReceipts {
    type Connection = MemoryReceiptTransaction;
    type Error = MemoryReceiptError;

    async fn claim(
        &self,
        connection: &mut Self::Connection,
        request: &ReceiptRequest,
        now: Timestamp,
    ) -> Result<Claimed, ClaimError<Self::Error>> {
        let now = postgres_timestamp(now);
        if let Some(row) = connection.writes.get(&request.id) {
            return Ok(row.found(request).replay(now)?);
        }
        let mut state = lock(&self.state);
        if state.claimed.contains(&request.id) {
            return Err(IdempotencyError::InProgress.into());
        }
        let known = state.rows.get(&request.id);
        if let Some(row) = known.filter(|row| row.deadlines.forget_at > now) {
            return Ok(row.found(request).replay(now)?);
        }
        state.claimed.insert(request.id.clone());
        let row = Row {
            fingerprint: request.fingerprint,
            deadlines: self.retention.deadlines(now),
            finished: false,
            answer: None,
        };
        connection.writes.insert(request.id.clone(), row);
        Ok(Claimed::Fresh(ReceiptClaim {
            request: request.clone(),
        }))
    }

    async fn finish(
        &self,
        connection: &mut Self::Connection,
        claim: ReceiptClaim,
        answer: &StoredAnswer,
    ) -> Result<(), Self::Error> {
        let row = connection
            .writes
            .get_mut(&claim.request.id)
            .filter(|row| !row.finished)
            .ok_or(MemoryReceiptError::ForeignClaim)?;
        row.finished = true;
        row.answer = Some(answer.clone());
        Ok(())
    }
}
