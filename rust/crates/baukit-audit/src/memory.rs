use std::{
    collections::{BTreeMap, HashMap},
    num::NonZeroU32,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use jiff::Timestamp;
use uuid::Uuid;

use crate::{
    AuditChain, AuditError, AuditEvent, AuditLog, ChainHead, ConsentChange, DataClass,
    EVENT_VERSION, RetentionBatch, RetentionCursor, RetentionPolicy, RetentionWork, StoredEntry,
    SubjectRef, TenantId,
    canonical::{EntryHeader, GENESIS, chain_hash, payload_digest},
    expiry::may_go,
    retention::count,
};

const CONSENT_CHANGED: &str = "consent_changed";
const SUBJECT_ERASED: &str = "subject_erased";
const EMPTY: ChainHead = ChainHead {
    seq: 0,
    hash: GENESIS,
    anchor_seq: 1,
    anchor_prev_hash: GENESIS,
};

/// [`AuditLog`] held in memory with the chain, pseudonym and retention rules of
/// [`crate::PostgresAuditLog`], behind the `test-support` feature.
/// It holds no entries of version 1.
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
/// Every call runs under one lock, so appends to one chain serialize as they do on the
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
        if let AuditEvent::SubjectErased { subject, .. } = event
            && state.has_consents(tenant, *subject)
        {
            state.append_to(tenant, AuditChain::Consent, event, occurred_at)?;
        }
        let chain = AuditChain::of(event.data_class());
        state.append_to(tenant, chain, event, occurred_at)
    }
}

impl State {
    fn has_consents(&self, tenant: &TenantId, subject: SubjectRef) -> bool {
        self.chain(&AuditChain::Consent.key(tenant))
            .any(|entry| entry.event_type == CONSENT_CHANGED && entry.subject == Some(subject))
    }

    fn chain(&self, key: &str) -> impl Iterator<Item = &StoredEntry> {
        self.entries
            .range((key.to_owned(), 0)..=(key.to_owned(), u64::MAX))
            .map(|(_, entry)| entry)
    }

    fn append_to(
        &mut self,
        tenant: &TenantId,
        chain: AuditChain,
        event: &AuditEvent,
        occurred_at: Timestamp,
    ) -> Result<StoredEntry, AuditError> {
        self.heads
            .entry(AuditChain::Main.key(tenant))
            .or_insert(EMPTY);
        let key = chain.key(tenant);
        let head = self.heads.entry(key.clone()).or_insert(EMPTY);
        let seq = head.seq.saturating_add(1);
        let prev_hash = head.hash;
        let header = EntryHeader {
            tenant,
            chain,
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
            chain,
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
        self.entries.insert((key, seq), entry.clone());
        Ok(entry)
    }

    fn redact(&mut self, key: &str, after_seq: u64, rows: usize, now: &Now<'_>) -> Vec<u64> {
        let chain: Vec<StoredEntry> = self.chain(key).cloned().collect();
        let redacted: Vec<u64> = chain
            .iter()
            .filter(|entry| entry.seq > after_seq && entry.payload.is_some())
            .filter(|entry| has_expired(entry, &chain, now))
            .take(rows)
            .map(|entry| entry.seq)
            .collect();
        for seq in &redacted {
            if let Some(entry) = self.entries.get_mut(&(key.to_owned(), *seq)) {
                entry.payload = None;
            }
        }
        redacted
    }

    fn delete_expired_start(&mut self, key: &str, rows: usize, now: &Now<'_>) -> u64 {
        let chain: Vec<StoredEntry> = self.chain(key).cloned().collect();
        let Some(head) = self.heads.get_mut(key) else {
            return 0;
        };
        let first_kept = chain
            .iter()
            .enumerate()
            .find(|(position, entry)| *position == rows || !has_expired(entry, &chain, now))
            .map(|(_, entry)| (entry.seq, entry.prev_hash));
        let (anchor_seq, anchor_prev_hash) =
            first_kept.unwrap_or((head.seq.saturating_add(1), head.hash));
        if anchor_seq <= head.anchor_seq {
            return 0;
        }
        head.anchor_seq = anchor_seq;
        head.anchor_prev_hash = anchor_prev_hash;
        let before = self.entries.len();
        self.entries
            .retain(|(chain, seq), _| chain != key || *seq >= anchor_seq);
        count(before.saturating_sub(self.entries.len()))
    }
}

struct Now<'a> {
    policy: &'a RetentionPolicy,
    now: Timestamp,
}

fn has_expired(entry: &StoredEntry, chain: &[StoredEntry], Now { policy, now }: &Now<'_>) -> bool {
    if entry.event_type != CONSENT_CHANGED {
        return may_go(policy, entry.data_class, Some(entry.occurred_at), *now);
    }
    entry.payload.is_none() || may_go(policy, DataClass::Consent, consent_end(entry, chain), *now)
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
        chain: AuditChain,
        after_seq: u64,
        limit: u32,
    ) -> Result<Vec<StoredEntry>, AuditError> {
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        Ok(self
            .state()
            .chain(&chain.key(tenant))
            .filter(|entry| entry.seq > after_seq)
            .take(limit)
            .cloned()
            .collect())
    }

    async fn head(
        &self,
        tenant: &TenantId,
        chain: AuditChain,
    ) -> Result<Option<ChainHead>, AuditError> {
        Ok(self.state().heads.get(&chain.key(tenant)).cloned())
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
            .filter(|key| !AuditChain::is_side_key(key))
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
        from: RetentionCursor,
        limit: NonZeroU32,
    ) -> Result<RetentionBatch, AuditError> {
        let key = from.chain.key(tenant);
        let rows = usize::try_from(limit.get()).unwrap_or(usize::MAX);
        let now = Now { policy, now };
        let mut state = self.state();
        Ok(match from.work {
            RetentionWork::Redact { after_seq } => {
                from.after_redacting(&state.redact(&key, after_seq, rows, &now), limit)
            }
            RetentionWork::Delete => {
                from.after_deleting(state.delete_expired_start(&key, rows, &now), limit)
            }
        })
    }
}
