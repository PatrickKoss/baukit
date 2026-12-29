use jiff::Timestamp;
use thiserror::Error;

use crate::{
    AuditChain, AuditError, AuditEvent, DataClass, SubjectRef, TenantId,
    canonical::{EntryHeader, Hash, chain_hash, payload_digest},
};

#[cfg(any(feature = "archive-job", feature = "test-support"))]
pub(crate) const CONSENT_CHANGED: &str = "consent_changed";
#[cfg(any(feature = "archive-job", feature = "test-support"))]
pub(crate) const SUBJECT_ERASED: &str = "subject_erased";

/// One persisted entry. `payload` is the stored event JSON, `None` once retention redacted it; its
/// digest stays in the chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredEntry {
    pub tenant: TenantId,
    pub chain: AuditChain,
    pub seq: u64,
    pub occurred_at: Timestamp,
    pub data_class: DataClass,
    pub event_type: String,
    pub event_version: u32,
    pub subject: Option<SubjectRef>,
    pub payload: Option<serde_json::Value>,
    pub payload_digest: Hash,
    pub prev_hash: Hash,
    pub hash: Hash,
}

impl StoredEntry {
    /// The event, when the payload is still present and parses.
    #[must_use]
    pub fn event(&self) -> Option<AuditEvent> {
        self.payload
            .clone()
            .and_then(|payload| serde_json::from_value(payload).ok())
    }

    /// The class whose period the payload follows. A consent entry of version 1 stores another one.
    #[cfg(feature = "archive-job")]
    pub(crate) fn payload_class(&self) -> DataClass {
        if self.event_type == CONSENT_CHANGED {
            DataClass::Consent
        } else {
            self.data_class
        }
    }

    #[must_use]
    pub fn header(&self) -> EntryHeader<'_> {
        EntryHeader {
            tenant: &self.tenant,
            chain: self.chain,
            seq: self.seq,
            occurred_at: self.occurred_at,
            data_class: self.data_class,
            event_type: &self.event_type,
            event_version: self.event_version,
            subject: self.subject,
            payload_digest: self.payload_digest,
        }
    }
}

/// The state of one chain: the last entry, and the anchor retention left behind. Entries below
/// `anchor_seq` are gone; the entry at `anchor_seq` links to `anchor_prev_hash`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainHead {
    pub seq: u64,
    pub hash: Hash,
    pub anchor_seq: u64,
    pub anchor_prev_hash: Hash,
}

/// Why verification stopped. `seq` is the first entry that does not fit.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ChainBreak {
    #[error("entry {seq}: expected seq {expected}")]
    Gap { seq: u64, expected: u64 },
    #[error("entry {seq}: prev_hash does not match the previous entry")]
    PrevHash { seq: u64 },
    #[error("entry {seq}: hash does not match its content")]
    Hash { seq: u64 },
    #[error("entry {seq}: payload does not match its digest")]
    Payload { seq: u64 },
    #[error("entry {seq}: belongs to another chain")]
    Chain { seq: u64 },
    #[error("head at {head_seq} does not match the last entry {last_seq}")]
    Head { head_seq: u64, last_seq: u64 },
}

#[cfg(feature = "maintenance")]
impl ChainBreak {
    /// The first entry the walk did not find, when an absent entry is the reason.
    pub(crate) const fn first_missing(&self) -> Option<u64> {
        match self {
            Self::Gap { expected, .. } => Some(*expected),
            Self::Head { head_seq, last_seq } if *last_seq < *head_seq => {
                Some(last_seq.saturating_add(1))
            }
            Self::Head { .. }
            | Self::PrevHash { .. }
            | Self::Hash { .. }
            | Self::Payload { .. }
            | Self::Chain { .. } => None,
        }
    }
}

/// Walks the entries of one chain in `seq` order from the anchor.
#[derive(Debug)]
pub struct ChainVerifier<'a> {
    tenant: &'a TenantId,
    chain: AuditChain,
    next_seq: u64,
    prev_hash: Hash,
    checked: u64,
}

impl<'a> ChainVerifier<'a> {
    #[must_use]
    pub const fn new(tenant: &'a TenantId, chain: AuditChain, head: &ChainHead) -> Self {
        Self {
            tenant,
            chain,
            next_seq: head.anchor_seq,
            prev_hash: head.anchor_prev_hash,
            checked: 0,
        }
    }

    #[cfg(feature = "maintenance")]
    /// Starts behind `head` instead of at its anchor.
    pub(crate) const fn after(tenant: &'a TenantId, chain: AuditChain, head: &ChainHead) -> Self {
        Self {
            tenant,
            chain,
            next_seq: head.seq.saturating_add(1),
            prev_hash: head.hash,
            checked: 0,
        }
    }

    /// The `seq` the next [`Self::check`] expects.
    #[must_use]
    pub const fn next_seq(&self) -> u64 {
        self.next_seq
    }

    /// # Errors
    ///
    /// [`VerifyError::Break`] when the entry does not continue the chain, and
    /// [`VerifyError::Audit`] when it cannot be encoded.
    pub fn check(&mut self, entry: &StoredEntry) -> Result<(), VerifyError> {
        let seq = entry.seq;
        if &entry.tenant != self.tenant || entry.chain != self.chain {
            return Err(ChainBreak::Chain { seq }.into());
        }
        if seq != self.next_seq {
            return Err(ChainBreak::Gap {
                seq,
                expected: self.next_seq,
            }
            .into());
        }
        if entry.prev_hash != self.prev_hash {
            return Err(ChainBreak::PrevHash { seq }.into());
        }
        if entry.payload.is_some() && !payload_matches(entry)? {
            return Err(ChainBreak::Payload { seq }.into());
        }
        if chain_hash(&entry.prev_hash, &entry.header())? != entry.hash {
            return Err(ChainBreak::Hash { seq }.into());
        }
        self.prev_hash = entry.hash;
        self.next_seq = seq.saturating_add(1);
        self.checked = self.checked.saturating_add(1);
        Ok(())
    }

    /// Checks that the last entry is the head and returns how many entries were checked.
    ///
    /// # Errors
    ///
    /// [`ChainBreak::Head`] when entries are missing at the end or the head hash differs.
    pub fn finish(self, head: &ChainHead) -> Result<u64, ChainBreak> {
        let last_seq = self.next_seq.saturating_sub(1);
        if last_seq != head.seq || self.prev_hash != head.hash {
            return Err(ChainBreak::Head {
                head_seq: head.seq,
                last_seq,
            });
        }
        Ok(self.checked)
    }
}

fn payload_matches(entry: &StoredEntry) -> Result<bool, AuditError> {
    let Some(event) = entry.event() else {
        return Ok(false);
    };
    Ok(payload_digest(&event)? == entry.payload_digest
        && event.event_type() == entry.event_type
        && event.data_class_at(entry.event_version) == entry.data_class
        && event.subject() == entry.subject)
}

#[derive(Debug, Error)]
pub enum VerifyError {
    #[error(transparent)]
    Break(#[from] ChainBreak),
    #[error(transparent)]
    Audit(#[from] AuditError),
}
