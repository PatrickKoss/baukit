use std::collections::BTreeSet;

use bytes::Bytes;
use proptest::prelude::*;

use super::*;
use crate::{
    Actor, AuditEvent, BillingChange, BillingReference, Code, ConsentChange, EVENT_VERSION,
    EntryHeader, GENESIS, LoginMethod, Outcome, chain_hash, payload_digest,
};

const FIRST_VERSION: u32 = 1;
const FIRST_MICROSECOND: i64 = 1_700_000_000_000_000;

fn codes(values: &[&str]) -> BTreeSet<Code> {
    values
        .iter()
        .map(|value| Code::new(value).expect("code"))
        .collect()
}

fn event(kind: u8, person: u128) -> AuditEvent {
    let subject = SubjectRef::from_uuid(Uuid::from_u128(person));
    match kind {
        0 => AuditEvent::Login {
            subject,
            method: LoginMethod::Oidc,
            outcome: Outcome::Denied,
        },
        1 => AuditEvent::ConsentChanged {
            subject,
            purpose: Code::new("analytics").expect("purpose"),
            policy_version: Code::new("v1").expect("version"),
            change: ConsentChange::Granted,
            given_at: None,
        },
        2 => AuditEvent::SubjectErased {
            actor: Actor::System,
            subject,
            request_id: Uuid::from_u128(person),
        },
        3 => AuditEvent::BillingChanged {
            subject,
            change: BillingChange::Purchased,
            reference: BillingReference::new("INV/2026#1").expect("reference"),
        },
        4 => AuditEvent::ConfigChanged {
            actor: Actor::System,
            key: Code::new("flags").expect("key"),
        },
        _ => AuditEvent::ApiTokenCreated {
            actor: Actor::Subject(subject),
            subject,
            token_id: Uuid::from_u128(person),
            permissions: Some(codes(&["notes:delete", "notes:read"])),
            ask_first: Some(codes(&["notes:delete"])),
        },
    }
}

#[derive(Clone, Copy, Debug)]
struct Step {
    kind: u8,
    person: u128,
    version: u32,
    micros: i64,
    redacted: bool,
}

fn step() -> impl Strategy<Value = Step> {
    (
        0_u8..6,
        0_u128..3,
        1_u32..=EVENT_VERSION,
        0_i64..9_000_000_000,
        any::<bool>(),
    )
        .prop_map(|(kind, person, version, micros, redacted)| Step {
            kind,
            person,
            version,
            micros,
            redacted,
        })
}

fn chain_of(steps: &[Step], first_seq: u64) -> Vec<StoredEntry> {
    let tenant = TenantId::new("tenant-1").expect("tenant");
    let mut prev_hash = GENESIS;
    let mut entries = Vec::new();
    for (seq, step) in (first_seq..).zip(steps) {
        let event = event(step.kind, step.person);
        let header = EntryHeader {
            tenant: &tenant,
            chain: AuditChain::Main,
            seq,
            occurred_at: Timestamp::from_microsecond(FIRST_MICROSECOND + step.micros)
                .expect("time"),
            data_class: event.data_class_at(step.version),
            event_type: event.event_type(),
            event_version: step.version,
            subject: event.subject(),
            payload_digest: payload_digest(&event).expect("digest"),
        };
        let hash = chain_hash(&prev_hash, &header).expect("hash");
        entries.push(StoredEntry {
            tenant: tenant.clone(),
            chain: header.chain,
            seq,
            occurred_at: header.occurred_at,
            data_class: header.data_class,
            event_type: header.event_type.to_owned(),
            event_version: header.event_version,
            subject: header.subject,
            payload: (!step.redacted).then(|| serde_json::to_value(&event).expect("payload")),
            payload_digest: header.payload_digest,
            prev_hash,
            hash,
        });
        prev_hash = hash;
    }
    entries
}

fn segment(entries: Vec<StoredEntry>) -> ChainSegment {
    ChainSegment::new(Uuid::from_u128(7), entries).expect("segment")
}

fn decode(objects: &[SegmentObject]) -> Result<ChainSegment, SegmentError> {
    let (headers, payloads) = objects.split_first().expect("headers");
    ChainSegment::decode(&headers.body, payloads.iter().map(|object| &*object.body))
}

/// What a reader of the segment sees: every field, and the event for the payload.
fn seen(segment: &ChainSegment) -> Vec<(StoredEntry, Option<AuditEvent>)> {
    segment
        .entries()
        .iter()
        .map(|entry| {
            let without_payload = StoredEntry {
                payload: None,
                ..entry.clone()
            };
            (without_payload, entry.event())
        })
        .collect()
}

proptest! {
    #[test]
    fn a_segment_reads_back_as_it_was_written(
        steps in prop::collection::vec(step(), 1..20),
        first_seq in 1_u64..1_000,
    ) {
        let written = segment(chain_of(&steps, first_seq));
        let objects = written.encode().expect("objects");
        prop_assert_eq!(decode(&objects).expect("decoded"), written);
        for object in objects {
            prop_assert_eq!(object.digest, crate::ArchiveDigest::of(&object.body));
        }
    }

    #[test]
    fn payloads_of_one_class_can_go_and_the_rest_stays_provable(
        steps in prop::collection::vec(step(), 1..20),
        gone in prop::sample::select(DataClass::ALL.to_vec()),
    ) {
        let written = segment(chain_of(&steps, 1));
        let mut objects = written.encode().expect("objects");
        objects.retain(|object| object.part != SegmentPart::Payloads(gone));
        let left = decode(&objects).expect("decoded");
        for (before, after) in written.entries().iter().zip(left.entries()) {
            let expected = before.payload.as_ref().filter(|_| before.payload_class() != gone);
            prop_assert_eq!(after.payload.as_ref(), expected);
            prop_assert_eq!(after.hash, before.hash);
        }
        prop_assert_eq!(left.bounds(), written.bounds());
    }

    #[test]
    fn a_changed_byte_never_reads_as_other_entries(
        steps in prop::collection::vec(step(), 1..8),
        object in any::<prop::sample::Index>(),
        place in any::<prop::sample::Index>(),
        flip in 1_u8..=255,
    ) {
        let written = segment(chain_of(&steps, 1));
        let mut objects = written.encode().expect("objects");
        let object = object.index(objects.len());
        let mut body = objects[object].body.to_vec();
        let place = place.index(body.len());
        body[place] ^= flip;
        objects[object].body = Bytes::from(body);
        if let Ok(read) = decode(&objects) {
            prop_assert_eq!(seen(&read), seen(&written));
        }
    }

    #[test]
    fn a_shortened_object_never_reads(
        steps in prop::collection::vec(step(), 1..8),
        object in any::<prop::sample::Index>(),
        length in any::<prop::sample::Index>(),
    ) {
        let written = segment(chain_of(&steps, 1));
        let mut objects = written.encode().expect("objects");
        let object = object.index(objects.len());
        let length = length.index(objects[object].body.len());
        objects[object].body = objects[object].body.slice(..length);
        prop_assert!(decode(&objects).is_err());
    }
}

const LOGIN: Step = Step {
    kind: 0,
    person: 1,
    version: FIRST_VERSION + 1,
    micros: 5,
    redacted: false,
};

#[test]
fn a_consent_of_version_1_goes_with_the_consent_payloads() {
    let consent = Step {
        kind: 1,
        version: FIRST_VERSION,
        ..LOGIN
    };
    let entries = chain_of(&[LOGIN, consent], 1);
    assert_eq!(entries[1].data_class, DataClass::Privacy);
    let parts: Vec<SegmentPart> = segment(entries)
        .encode()
        .expect("objects")
        .iter()
        .map(|object| object.part)
        .collect();
    assert_eq!(
        parts,
        [
            SegmentPart::Headers,
            SegmentPart::Payloads(DataClass::Security),
            SegmentPart::Payloads(DataClass::Consent),
        ]
    );
}

#[test]
fn an_entry_of_version_3_proves_what_a_token_has_to_ask_for() {
    let token = Step {
        kind: 5,
        version: 3,
        ..LOGIN
    };
    let written = segment(chain_of(&[LOGIN, token], 1));
    let mut objects = written.encode().expect("objects");
    let read = decode(&objects).expect("decoded");
    let Some(AuditEvent::ApiTokenCreated { ask_first, .. }) = read.entries()[1].event() else {
        panic!("the payload is another event");
    };
    assert_eq!(ask_first, Some(codes(&["notes:delete"])));

    let security = std::str::from_utf8(&objects[1].body).expect("text");
    let changed = security.replace(r#""ask_first":["notes:delete"]"#, r#""ask_first":[]"#);
    assert_ne!(changed, security);
    objects[1].body = Bytes::from(changed);
    assert!(decode(&objects).is_err());
}

#[test]
fn entries_that_do_not_continue_each_other_form_no_segment() {
    let mut gap = chain_of(&[LOGIN, LOGIN, LOGIN], 1);
    gap.remove(1);
    assert!(matches!(
        ChainSegment::new(Uuid::nil(), gap),
        Err(SegmentError::Break(crate::ChainBreak::Gap { .. }))
    ));
    let mut changed = chain_of(&[LOGIN, LOGIN], 1);
    changed[1].payload = changed[1].payload.take().map(|mut payload| {
        payload["outcome"] = "succeeded".into();
        payload
    });
    assert!(matches!(
        ChainSegment::new(Uuid::nil(), changed),
        Err(SegmentError::Break(crate::ChainBreak::Payload { seq: 2 }))
    ));
    assert!(ChainSegment::new(Uuid::nil(), Vec::new()).is_err());
}

#[test]
fn payloads_of_another_segment_are_refused() {
    let entries = chain_of(&[LOGIN], 1);
    let one = segment(entries.clone()).encode().expect("objects");
    let other = ChainSegment::new(Uuid::from_u128(8), entries)
        .and_then(|segment| segment.encode())
        .expect("objects");
    assert!(ChainSegment::decode(&one[0].body, [&*other[1].body]).is_err());
}

#[test]
fn the_first_format_stays_readable() {
    let headers = include_str!("testdata/headers-v1.jsonl");
    let security = include_str!("testdata/security-v1.jsonl");
    let read = ChainSegment::decode(headers.as_bytes(), [security.as_bytes()]).expect("segment");
    assert_eq!(read, segment(chain_of(&[LOGIN], 1)));

    let objects = read.encode().expect("objects");
    assert_eq!(objects[0].body, headers);
    assert_eq!(objects[1].body, security);
    assert_eq!(
        objects[1].key.as_str(),
        "main/00000000-0000-0000-0000-000000000007/security"
    );
}

#[test]
fn a_later_format_is_named_in_the_error() {
    let later = b"{\"format\":\"baukit-audit-headers/v2\",\"other\":1}\n";
    assert!(matches!(
        ChainSegment::decode(later, []),
        Err(SegmentError::UnknownFormat(format)) if format == "baukit-audit-headers/v2"
    ));
}
