//! Replays the chains in `fixtures/audit`, written by an independent reference encoder.
use std::{error::Error, fs, path::PathBuf};

use baukit_audit::{
    AuditChain, AuditEvent, ChainHead, ChainVerifier, GENESIS, Hash, StoredEntry, TenantId,
    chain_hash, entry_bytes, payload_bytes, payload_digest,
};
use jiff::Timestamp;
use serde_json::Value;

/// The version of each fixture file and the chains it holds.
const CHAINS: [(u32, AuditChain); 5] = [
    (1, AuditChain::Main),
    (2, AuditChain::Main),
    (2, AuditChain::Consent),
    (2, AuditChain::Billing),
    (3, AuditChain::Main),
];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn field<'a>(value: &'a Value, name: &str) -> Result<&'a Value, Box<dyn Error>> {
    value
        .get(name)
        .ok_or_else(|| format!("missing {name}").into())
}

fn text<'a>(value: &'a Value, name: &str) -> Result<&'a str, Box<dyn Error>> {
    field(value, name)?
        .as_str()
        .ok_or_else(|| format!("{name} is not a string").into())
}

fn hash(value: &Value, name: &str) -> Result<Hash, Box<dyn Error>> {
    let text = text(value, name)?;
    let bytes = (0..text.len())
        .step_by(2)
        .map(|at| {
            text.get(at..at + 2)
                .ok_or("odd hex")
                .and_then(|pair| u8::from_str_radix(pair, 16).map_err(|_| "bad hex"))
        })
        .collect::<Result<Vec<u8>, _>>()?;
    Ok(Hash::try_from(bytes.as_slice())?)
}

fn load(version: u32) -> Result<Value, Box<dyn Error>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../../fixtures/audit/chain-v{version}.json"));
    Ok(serde_json::from_str(&fs::read_to_string(path)?)?)
}

/// The vectors of one chain. The file of version 1 has the main chain only and does not name it.
fn vectors(fixture: &Value, chain: AuditChain) -> Result<Vec<&Value>, Box<dyn Error>> {
    let entries = field(fixture, "entries")?.as_array().ok_or("entries")?;
    Ok(entries
        .iter()
        .filter(|vector| {
            vector
                .get("chain")
                .map_or(chain == AuditChain::Main, |name| name == chain.as_str())
        })
        .collect())
}

fn stored(
    tenant: &TenantId,
    (version, chain): (u32, AuditChain),
    vector: &Value,
) -> Result<StoredEntry, Box<dyn Error>> {
    let event: AuditEvent = serde_json::from_value(field(vector, "event")?.clone())?;
    let micros = field(vector, "occurred_at_micros")?
        .as_i64()
        .ok_or("micros")?;
    Ok(StoredEntry {
        tenant: tenant.clone(),
        chain,
        seq: field(vector, "seq")?.as_u64().ok_or("seq")?,
        occurred_at: Timestamp::from_microsecond(micros)?,
        data_class: event.data_class(),
        event_type: event.event_type().to_owned(),
        event_version: version,
        subject: event.subject(),
        payload: Some(field(vector, "event")?.clone()),
        payload_digest: payload_digest(&event)?,
        prev_hash: hash(vector, "prev_hash")?,
        hash: hash(vector, "hash")?,
    })
}

#[test]
fn encoding_matches_the_reference_vectors() -> Result<(), Box<dyn Error>> {
    for (version, chain) in CHAINS {
        let fixture = load(version)?;
        let tenant = TenantId::new(text(&fixture, "tenant")?)?;
        let entries = vectors(&fixture, chain)?;
        assert!(!entries.is_empty(), "{version} {chain:?}");
        let mut prev = GENESIS;
        for vector in entries {
            let event: AuditEvent = serde_json::from_value(field(vector, "event")?.clone())?;
            assert_eq!(hex(&payload_bytes(&event)?), text(vector, "payload_bytes")?);
            assert_eq!(
                hex(&payload_digest(&event)?),
                text(vector, "payload_digest")?
            );
            let entry = stored(&tenant, (version, chain), vector)?;
            assert_eq!(
                hex(&entry_bytes(&entry.header())?),
                text(vector, "entry_bytes")?
            );
            assert_eq!(entry.prev_hash, prev);
            assert_eq!(chain_hash(&prev, &entry.header())?, entry.hash);
            assert_eq!(serde_json::to_value(&event)?, *field(vector, "event")?);
            prev = entry.hash;
        }
    }
    Ok(())
}

fn chain() -> Result<(TenantId, Vec<StoredEntry>, ChainHead), Box<dyn Error>> {
    chain_of(1, AuditChain::Main)
}

fn chain_of(
    version: u32,
    chain: AuditChain,
) -> Result<(TenantId, Vec<StoredEntry>, ChainHead), Box<dyn Error>> {
    let fixture = load(version)?;
    let tenant = TenantId::new(text(&fixture, "tenant")?)?;
    let entries = vectors(&fixture, chain)?
        .into_iter()
        .map(|vector| stored(&tenant, (version, chain), vector))
        .collect::<Result<Vec<_>, _>>()?;
    let last = entries.last().ok_or("empty")?;
    let head = ChainHead {
        seq: last.seq,
        hash: last.hash,
        anchor_seq: 1,
        anchor_prev_hash: GENESIS,
    };
    Ok((tenant, entries, head))
}

fn verify(
    tenant: &TenantId,
    entries: &[StoredEntry],
    head: &ChainHead,
) -> Result<u64, Box<dyn Error>> {
    let mut verifier = ChainVerifier::new(tenant, entries.first().ok_or("empty")?.chain, head);
    for entry in entries {
        verifier.check(entry)?;
    }
    Ok(verifier.finish(head)?)
}

#[test]
fn intact_chain_verifies() -> Result<(), Box<dyn Error>> {
    for (version, chain) in CHAINS {
        let (tenant, entries, head) = chain_of(version, chain)?;
        assert_eq!(verify(&tenant, &entries, &head)?, head.seq);
    }
    Ok(())
}

#[test]
fn edited_payload_breaks_the_chain() -> Result<(), Box<dyn Error>> {
    let (tenant, mut entries, head) = chain()?;
    let entry = entries.get_mut(1).ok_or("entry")?;
    if let Some(Value::Object(map)) = &mut entry.payload {
        map.insert("role".to_owned(), Value::from("tenant.owner"));
    }
    let error = verify(&tenant, &entries, &head)
        .err()
        .ok_or("expected a break")?;
    assert_eq!(
        error.to_string(),
        "entry 2: payload does not match its digest"
    );
    Ok(())
}

#[test]
fn edited_header_breaks_the_chain() -> Result<(), Box<dyn Error>> {
    let (tenant, mut entries, head) = chain()?;
    let entry = entries.get_mut(0).ok_or("entry")?;
    entry.occurred_at = Timestamp::from_microsecond(1)?;
    let error = verify(&tenant, &entries, &head)
        .err()
        .ok_or("expected a break")?;
    assert_eq!(
        error.to_string(),
        "entry 1: hash does not match its content"
    );
    Ok(())
}

#[test]
fn removed_entry_breaks_the_chain() -> Result<(), Box<dyn Error>> {
    let (tenant, mut entries, head) = chain()?;
    entries.remove(1);
    let error = verify(&tenant, &entries, &head)
        .err()
        .ok_or("expected a break")?;
    assert_eq!(error.to_string(), "entry 3: expected seq 2");
    Ok(())
}

#[test]
fn truncated_tail_breaks_the_chain() -> Result<(), Box<dyn Error>> {
    let (tenant, mut entries, head) = chain()?;
    entries.pop();
    let error = verify(&tenant, &entries, &head)
        .err()
        .ok_or("expected a break")?;
    assert_eq!(
        error.to_string(),
        "head at 3 does not match the last entry 2"
    );
    Ok(())
}

#[test]
fn redacted_payload_still_verifies() -> Result<(), Box<dyn Error>> {
    let (tenant, mut entries, head) = chain()?;
    entries.get_mut(0).ok_or("entry")?.payload = None;
    assert_eq!(verify(&tenant, &entries, &head)?, 3);
    Ok(())
}

#[test]
fn anchor_lets_the_chain_start_later() -> Result<(), Box<dyn Error>> {
    let (tenant, mut entries, mut head) = chain()?;
    let first = entries.remove(0);
    head.anchor_seq = 2;
    head.anchor_prev_hash = first.hash;
    assert_eq!(verify(&tenant, &entries, &head)?, 2);
    head.anchor_prev_hash = GENESIS;
    assert!(verify(&tenant, &entries, &head).is_err());
    Ok(())
}

#[test]
fn entry_of_another_tenant_is_rejected() -> Result<(), Box<dyn Error>> {
    let (tenant, mut entries, head) = chain()?;
    entries.get_mut(0).ok_or("entry")?.tenant = TenantId::new("tenant-b")?;
    let error = verify(&tenant, &entries, &head)
        .err()
        .ok_or("expected a break")?;
    assert_eq!(error.to_string(), "entry 1: belongs to another chain");
    Ok(())
}

#[test]
fn billing_references_take_invoice_numbers_and_no_personal_data() {
    use baukit_audit::BillingReference;
    for reference in [
        "INV-2026/0042",
        "GPA.3388-1234#1",
        "in_1QxYz",
        &"9".repeat(128),
    ] {
        assert!(BillingReference::new(reference).is_ok(), "{reference}");
    }
    for reference in [
        "",
        "Jane Doe",
        "jane@example.com",
        "M\u{fc}ller",
        &"9".repeat(129),
    ] {
        assert!(BillingReference::new(reference).is_err(), "{reference}");
    }
    let parsed: Result<AuditEvent, _> = serde_json::from_value(serde_json::json!({
        "type": "billing_changed", "subject": "0190a4c2-7e11-7c3a-9f00-00000000a11c",
        "change": "purchased", "reference": "Jane Doe"
    }));
    assert!(parsed.is_err());
}

#[test]
fn codes_reject_free_text() {
    assert!(baukit_audit::Code::new("tenant.admin").is_ok());
    assert!(baukit_audit::Code::new("Jane Doe").is_err());
    assert!(baukit_audit::Code::new("").is_err());
    assert!(baukit_audit::Code::new(&"a".repeat(65)).is_err());
    let parsed: Result<AuditEvent, _> = serde_json::from_value(serde_json::json!({
        "type": "config_changed", "actor": {"kind": "system"}, "key": "jane@example.com"
    }));
    assert!(parsed.is_err());
}
