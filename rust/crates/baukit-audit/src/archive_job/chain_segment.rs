use std::collections::BTreeMap;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    SegmentError, SegmentKind, SegmentObject, SegmentPart,
    lines::{hex, push_line, read_first, read_line},
};
use crate::{
    AuditChain, ChainHead, ChainVerifier, DataClass, Hash, StoredEntry, SubjectRef, TenantId,
};

const HEADERS_FORMAT: &str = "baukit-audit-headers/v1";
const PAYLOADS_FORMAT: &str = "baukit-audit-payloads/v1";

/// A run of entries of one chain without a gap, as the archive keeps it.
///
/// One object holds the entries without their payloads. Each class has an object with its payloads, so
/// the payloads of one class can go while the chain stays provable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainSegment {
    id: Uuid,
    tenant: TenantId,
    chain: AuditChain,
    entries: Vec<StoredEntry>,
    end: ChainHead,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HeadersStart {
    format: String,
    segment: Uuid,
    tenant: String,
    chain: String,
    entries: u64,
    #[serde(with = "hex")]
    first_prev_hash: Hash,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HeaderLine {
    seq: u64,
    occurred_at: Timestamp,
    data_class: String,
    event_type: String,
    event_version: u32,
    subject: Option<SubjectRef>,
    #[serde(with = "hex")]
    payload_digest: Hash,
    #[serde(with = "hex")]
    hash: Hash,
    /// Whether the segment was written with the payload. It is `false` for one that retention had
    /// already redacted.
    payload: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PayloadsStart {
    format: String,
    segment: Uuid,
    class: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PayloadLine {
    seq: u64,
    payload: serde_json::Value,
}

impl ChainSegment {
    /// Checks that `entries` continue each other and that every hash and payload fits.
    ///
    /// # Errors
    ///
    /// [`SegmentError::Break`] for the first entry that does not fit, and [`SegmentError::Malformed`]
    /// without an entry.
    pub fn new(id: Uuid, entries: Vec<StoredEntry>) -> Result<Self, SegmentError> {
        let first = entries
            .first()
            .ok_or(SegmentError::Malformed("a segment has at least one entry"))?;
        let (tenant, chain) = (first.tenant.clone(), first.chain);
        let start = ChainHead {
            seq: first.seq,
            hash: first.hash,
            anchor_seq: first.seq,
            anchor_prev_hash: first.prev_hash,
        };
        let mut verifier = ChainVerifier::new(&tenant, chain, &start);
        for entry in &entries {
            verifier.check(entry)?;
        }
        let end = entries.last().map_or(start.clone(), |last| ChainHead {
            seq: last.seq,
            hash: last.hash,
            ..start
        });
        Ok(Self {
            id,
            tenant,
            chain,
            entries,
            end,
        })
    }

    #[must_use]
    pub const fn id(&self) -> Uuid {
        self.id
    }

    #[must_use]
    pub const fn tenant(&self) -> &TenantId {
        &self.tenant
    }

    #[must_use]
    pub const fn chain(&self) -> AuditChain {
        self.chain
    }

    /// The entries in the order of their `seq`. A payload is `None` when it was redacted before the
    /// segment was written, or when its object was not passed to [`Self::decode`].
    #[must_use]
    pub fn entries(&self) -> &[StoredEntry] {
        &self.entries
    }

    /// The first `seq` and its `prev_hash` as the anchor, and the last `seq` and its hash as the head.
    #[must_use]
    pub const fn bounds(&self) -> &ChainHead {
        &self.end
    }

    /// Builds the objects: the headers, then one for each class with a payload.
    ///
    /// # Errors
    ///
    /// [`SegmentError::Malformed`] when an entry cannot be written as JSON.
    pub fn encode(&self) -> Result<Vec<SegmentObject>, SegmentError> {
        let kind = SegmentKind::Chain(self.chain);
        let mut objects = vec![SegmentObject::new(
            kind,
            self.id,
            SegmentPart::Headers,
            self.header_bytes()?,
        )?];
        for class in DataClass::ALL {
            if let Some(body) = self.payload_bytes(class)? {
                let part = SegmentPart::Payloads(class);
                objects.push(SegmentObject::new(kind, self.id, part, body)?);
            }
        }
        Ok(objects)
    }

    /// Reads a segment back from its headers and from those payload objects that still exist, and
    /// checks it like [`Self::new`].
    ///
    /// # Errors
    ///
    /// [`SegmentError::UnknownFormat`] for an object of a later format, [`SegmentError::Break`] when an
    /// entry does not fit, and [`SegmentError::Malformed`] when an object belongs to another segment or
    /// does not hold exactly the payloads of its class.
    pub fn decode<'a>(
        headers: &[u8],
        payloads: impl IntoIterator<Item = &'a [u8]>,
    ) -> Result<Self, SegmentError> {
        let mut headers = Headers::read(headers)?;
        for object in payloads {
            headers.add_payloads(object)?;
        }
        Self::new(headers.segment, headers.entries)
    }

    fn header_bytes(&self) -> Result<Vec<u8>, SegmentError> {
        let mut out = Vec::new();
        push_line(
            &mut out,
            &HeadersStart {
                format: HEADERS_FORMAT.to_owned(),
                segment: self.id,
                tenant: self.tenant.as_str().to_owned(),
                chain: self.chain.as_str().to_owned(),
                entries: crate::retention::count(self.entries.len()),
                first_prev_hash: self.end.anchor_prev_hash,
            },
        )?;
        for entry in &self.entries {
            push_line(
                &mut out,
                &HeaderLine {
                    seq: entry.seq,
                    occurred_at: entry.occurred_at,
                    data_class: entry.data_class.as_str().to_owned(),
                    event_type: entry.event_type.clone(),
                    event_version: entry.event_version,
                    subject: entry.subject,
                    payload_digest: entry.payload_digest,
                    hash: entry.hash,
                    payload: entry.payload.is_some(),
                },
            )?;
        }
        Ok(out)
    }

    fn payload_bytes(&self, class: DataClass) -> Result<Option<Vec<u8>>, SegmentError> {
        let mut lines = Vec::new();
        for entry in &self.entries {
            if entry.payload_class() != class {
                continue;
            }
            if let Some(payload) = &entry.payload {
                let line = PayloadLine {
                    seq: entry.seq,
                    payload: payload.clone(),
                };
                push_line(&mut lines, &line)?;
            }
        }
        if lines.is_empty() {
            return Ok(None);
        }
        let mut out = Vec::new();
        push_line(
            &mut out,
            &PayloadsStart {
                format: PAYLOADS_FORMAT.to_owned(),
                segment: self.id,
                class: class.as_str().to_owned(),
            },
        )?;
        out.append(&mut lines);
        Ok(Some(out))
    }
}

struct Headers {
    segment: Uuid,
    entries: Vec<StoredEntry>,
    /// The entries of each class whose payload the segment was written with, by `seq`.
    missing: BTreeMap<&'static str, BTreeMap<u64, usize>>,
}

impl Headers {
    fn read(bytes: &[u8]) -> Result<Self, SegmentError> {
        let (start, lines) = read_first::<HeadersStart>(bytes, HEADERS_FORMAT)?;
        let tenant = TenantId::new(&start.tenant)?;
        let chain = AuditChain::ALL
            .into_iter()
            .find(|chain| chain.as_str() == start.chain)
            .ok_or(SegmentError::Malformed("unknown chain"))?;
        let mut headers = Self {
            segment: start.segment,
            entries: Vec::new(),
            missing: BTreeMap::new(),
        };
        let mut prev_hash = start.first_prev_hash;
        for line in lines {
            let line: HeaderLine = read_line(line)?;
            let entry = StoredEntry {
                tenant: tenant.clone(),
                chain,
                seq: line.seq,
                occurred_at: line.occurred_at,
                data_class: DataClass::parse(&line.data_class)?,
                event_type: line.event_type,
                event_version: line.event_version,
                subject: line.subject,
                payload: None,
                payload_digest: line.payload_digest,
                prev_hash,
                hash: line.hash,
            };
            prev_hash = entry.hash;
            if line.payload {
                headers
                    .missing
                    .entry(entry.payload_class().as_str())
                    .or_default()
                    .insert(entry.seq, headers.entries.len());
            }
            headers.entries.push(entry);
        }
        if crate::retention::count(headers.entries.len()) != start.entries {
            return Err(SegmentError::Malformed("entries are missing at the end"));
        }
        Ok(headers)
    }

    fn add_payloads(&mut self, object: &[u8]) -> Result<(), SegmentError> {
        let (start, lines) = read_first::<PayloadsStart>(object, PAYLOADS_FORMAT)?;
        if start.segment != self.segment {
            return Err(SegmentError::Malformed("payloads of another segment"));
        }
        let mut missing = self
            .missing
            .remove(start.class.as_str())
            .ok_or(SegmentError::Malformed("payloads that no header expects"))?;
        for line in lines {
            let PayloadLine { seq, payload } = read_line(line)?;
            let entry = missing
                .remove(&seq)
                .and_then(|place| self.entries.get_mut(place))
                .ok_or(SegmentError::Malformed("a payload that no header expects"))?;
            entry.payload = Some(payload);
        }
        if missing.is_empty() {
            Ok(())
        } else {
            Err(SegmentError::Malformed("a payload is missing"))
        }
    }
}

#[cfg(test)]
#[path = "chain_segment_tests.rs"]
mod tests;
