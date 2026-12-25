use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    num::NonZeroU32,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use jiff::Timestamp;
use uuid::Uuid;

use crate::{
    AuditError, AuditEvent, AuditLog, ChainHead, ConsentChange, DataClass, EVENT_VERSION,
    RetentionOutcome, RetentionPolicy, StoredEntry, SubjectRef, TenantId,
    canonical::{EntryHeader, GENESIS, chain_hash, payload_digest},
    expiry::may_go,
};

const CONSENT_CHANGED: &str = "consent_changed";
const SUBJECT_ERASED: &str = "subject_erased";

/// [`AuditLog`] held in memory with the chain, pseudonym and retention rules of
/// [`crate::PostgresAuditLog`], behind the `test-support` feature.
///
/// `tests/adapter_vs_fake.rs` holds it equal to the PostgreSQL adapter on generated command
/// streams. Three differences stay out of those streams:
///
/// - Both adapters mint a pseudonym as a random UUID, so the streams compare whether a
///   pseudonym is new or repeated, and events carry fixed subjects instead of pseudonyms.
/// - Tenants are listed in byte order. PostgreSQL lists them in the database collation, which
///   agrees for the lowercase ASCII tenant ids the streams use.
/// - An external id outside 1 to 256 bytes gets a pseudonym here. PostgreSQL's `CHECK`
///   rejects it, so the streams use short ids.
///
/// Every call runs under one lock, so appends to one tenant serialize as they do on the
/// PostgreSQL head row. Clones share one log.
#[derive(Clone, Debug, Default)]
pub struct MemoryAuditLog {
    state: Arc<Mutex<State>>,
}

#[derive(Debug, Default)]
struct State {
    heads: BTreeMap<String, ChainHead>,
    entries: BTreeMap<(String, u64), StoredEntry>,
    subjects: HashMap<(String, String), SubjectRef>,
}

impl MemoryAuditLog {
    /// Creates an empty log.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn append_now(
        &self,
        tenant: &TenantId,
        event: &AuditEvent,
        occurred_at: Timestamp,
    ) -> Result<StoredEntry, AuditError> {
        let occurred_at = Timestamp::from_microsecond(occurred_at.as_microsecond())
            .map_err(|_| AuditError::InvalidInput("timestamp out of range"))?;
        let mut state = self.state();
        let head = state
            .heads
            .entry(tenant.as_str().to_owned())
            .or_insert(ChainHead {
                seq: 0,
                hash: GENESIS,
                anchor_seq: 1,
                anchor_prev_hash: GENESIS,
            });
        let seq = head.seq.saturating_add(1);
        let prev_hash = head.hash;
        let header = EntryHeader {
            tenant,
            seq,
            occurred_at,
            data_class: event.data_class(),
            event_type: event.event_type(),
            event_version: EVENT_VERSION,
            subject: event.subject(),
            payload_digest: payload_digest(event)?,
        };
        let hash = chain_hash(&prev_hash, &header)?;
        let payload = serde_json::to_value(event)
            .map_err(|_| AuditError::InvalidInput("event is not JSON"))?;
        let entry = StoredEntry {
            tenant: tenant.clone(),
            seq,
            occurred_at,
            data_class: header.data_class,
            event_type: header.event_type.to_owned(),
            event_version: EVENT_VERSION,
            subject: header.subject,
            payload: Some(payload),
            payload_digest: header.payload_digest,
            prev_hash,
            hash,
        };
        head.seq = seq;
        head.hash = hash;
        state
            .entries
            .insert((tenant.as_str().to_owned(), seq), entry.clone());
        Ok(entry)
    }

    fn retain_now(
        &self,
        tenant: &TenantId,
        policy: &RetentionPolicy,
        now: Timestamp,
        limit: NonZeroU32,
    ) -> RetentionOutcome {
        let mut state = self.state();
        let State { heads, entries, .. } = &mut *state;
        let Some(head) = heads.get_mut(tenant.as_str()) else {
            return RetentionOutcome::default();
        };
        let rows = usize::try_from(limit.get()).unwrap_or(usize::MAX);
        let chain = chain_of(entries, tenant);
        let redact: BTreeSet<u64> = chain
            .iter()
            .filter(|entry| entry.payload.is_some() && has_expired(entry, &chain, policy, now))
            .take(rows)
            .map(|entry| entry.seq)
            .collect();
        for entry in entries
            .values_mut()
            .filter(|entry| entry.tenant == *tenant && redact.contains(&entry.seq))
        {
            entry.payload = None;
        }
        let redacted = u64::try_from(redact.len()).unwrap_or(u64::MAX);
        let chain = chain_of(entries, tenant);
        let first_kept = chain
            .iter()
            .enumerate()
            .find(|(position, entry)| *position == rows || !has_expired(entry, &chain, policy, now))
            .map(|(_, entry)| (entry.seq, entry.prev_hash));
        let (anchor_seq, anchor_prev_hash) =
            first_kept.unwrap_or((head.seq.saturating_add(1), head.hash));
        if anchor_seq <= head.anchor_seq {
            return RetentionOutcome::of_batch(redacted, 0, head.anchor_seq, limit);
        }
        head.anchor_seq = anchor_seq;
        head.anchor_prev_hash = anchor_prev_hash;
        let before = entries.len();
        entries.retain(|_, entry| entry.tenant != *tenant || entry.seq >= anchor_seq);
        let deleted = u64::try_from(before.saturating_sub(entries.len())).unwrap_or(u64::MAX);
        RetentionOutcome::of_batch(redacted, deleted, anchor_seq, limit)
    }
}

fn chain_of(entries: &BTreeMap<(String, u64), StoredEntry>, tenant: &TenantId) -> Vec<StoredEntry> {
    entries
        .values()
        .filter(|entry| entry.tenant == *tenant)
        .cloned()
        .collect()
}

fn has_expired(
    entry: &StoredEntry,
    chain: &[StoredEntry],
    policy: &RetentionPolicy,
    now: Timestamp,
) -> bool {
    if entry.event_type != CONSENT_CHANGED {
        return may_go(policy, entry.data_class, Some(entry.occurred_at), now);
    }
    entry.payload.is_none() || may_go(policy, DataClass::Consent, consent_end(entry, chain), now)
}

/// A consent ends with the next decision of the account about the same purpose, or with its erasure.
fn consent_end(entry: &StoredEntry, chain: &[StoredEntry]) -> Option<Timestamp> {
    let Some(AuditEvent::ConsentChanged {
        purpose, change, ..
    }) = entry.event()
    else {
        return None;
    };
    if change == ConsentChange::Withdrawn {
        return Some(entry.occurred_at);
    }
    chain
        .iter()
        .filter(|later| later.seq > entry.seq && later.subject == entry.subject)
        .filter(|later| {
            later.event_type == SUBJECT_ERASED
                || matches!(
                    later.event(),
                    Some(AuditEvent::ConsentChanged { purpose: other, .. }) if other == purpose
                )
        })
        .map(|later| later.occurred_at)
        .min()
}

impl AuditLog for MemoryAuditLog {
    async fn append(
        &self,
        tenant: &TenantId,
        event: &AuditEvent,
        occurred_at: Timestamp,
    ) -> Result<StoredEntry, AuditError> {
        self.append_now(tenant, event, occurred_at)
    }

    async fn entries(
        &self,
        tenant: &TenantId,
        after_seq: u64,
        limit: u32,
    ) -> Result<Vec<StoredEntry>, AuditError> {
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        Ok(self
            .state()
            .entries
            .values()
            .filter(|entry| entry.tenant == *tenant && entry.seq > after_seq)
            .take(limit)
            .cloned()
            .collect())
    }

    async fn head(&self, tenant: &TenantId) -> Result<Option<ChainHead>, AuditError> {
        Ok(self.state().heads.get(tenant.as_str()).cloned())
    }

    async fn tenants(
        &self,
        after: Option<&TenantId>,
        limit: u32,
    ) -> Result<Vec<TenantId>, AuditError> {
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        self.state()
            .heads
            .keys()
            .filter(|tenant| after.is_none_or(|after| tenant.as_str() > after.as_str()))
            .take(limit)
            .map(|tenant| TenantId::new(tenant))
            .collect()
    }

    async fn pseudonym(
        &self,
        tenant: &TenantId,
        external_id: &str,
    ) -> Result<SubjectRef, AuditError> {
        Ok(*self
            .state()
            .subjects
            .entry((tenant.as_str().to_owned(), external_id.to_owned()))
            .or_insert_with(|| SubjectRef::from_uuid(Uuid::new_v4())))
    }

    async fn forget_subject(
        &self,
        tenant: &TenantId,
        external_id: &str,
    ) -> Result<bool, AuditError> {
        Ok(self
            .state()
            .subjects
            .remove(&(tenant.as_str().to_owned(), external_id.to_owned()))
            .is_some())
    }

    async fn retain_batch(
        &self,
        tenant: &TenantId,
        policy: &RetentionPolicy,
        now: Timestamp,
        limit: NonZeroU32,
    ) -> Result<RetentionOutcome, AuditError> {
        Ok(self.retain_now(tenant, policy, now, limit))
    }
}
