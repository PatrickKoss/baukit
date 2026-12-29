//! Entries of versions 1 and 2 next to those of the version this release writes.
use std::collections::BTreeSet;

use baukit_audit::{
    Actor, AuditChain, AuditEvent, AuditLog as _, ChainHead, ChainVerifier, Code, DataClass,
    EVENT_VERSION, EntryHeader, GENESIS, GrantChange, Hash, MemoryAuditLog, StoredEntry,
    SubjectRef, TenantId, chain_hash, payload_bytes, payload_digest,
};
use jiff::Timestamp;
use serde_json::{Value, json};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SUBJECT: &str = "0190a4c2-7e11-7c3a-9f00-00000000a11c";
const ID: &str = "0190a4c2-7e11-7c3a-9f00-00000000c0de";

fn lp(out: &mut Vec<u8>, value: &str) -> TestResult {
    out.extend_from_slice(&u32::try_from(value.len())?.to_be_bytes());
    out.extend_from_slice(value.as_bytes());
    Ok(())
}

fn encoded(
    event_type: &str,
    fields: &[(&str, &str)],
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut out = Vec::new();
    lp(&mut out, "baukit-audit/payload/v1")?;
    lp(&mut out, event_type)?;
    for (name, value) in fields {
        lp(&mut out, name)?;
        out.push(1);
        lp(&mut out, value)?;
    }
    Ok(out)
}

fn token_created(permissions: Option<&[&str]>) -> Value {
    let mut event = json!({
        "type": "api_token_created",
        "actor": {"kind": "subject", "subject": SUBJECT},
        "subject": SUBJECT,
        "token_id": ID,
    });
    if let (Some(permissions), Some(fields)) = (permissions, event.as_object_mut()) {
        fields.insert("permissions".to_owned(), json!(permissions));
    }
    event
}

fn subject() -> Result<SubjectRef, uuid::Error> {
    Ok(SubjectRef::from_uuid(Uuid::parse_str(SUBJECT)?))
}

fn first_entry(
    tenant: &TenantId,
    version: u32,
    data_class: DataClass,
    payload: Value,
) -> Result<StoredEntry, Box<dyn std::error::Error>> {
    let event: AuditEvent = serde_json::from_value(payload.clone())?;
    let header = EntryHeader {
        tenant,
        chain: AuditChain::of(data_class),
        seq: 1,
        occurred_at: Timestamp::from_second(1_800_000_000)?,
        data_class,
        event_type: event.event_type(),
        event_version: version,
        subject: event.subject(),
        payload_digest: payload_digest(&event)?,
    };
    let hash = chain_hash(&GENESIS, &header)?;
    Ok(StoredEntry {
        tenant: tenant.clone(),
        chain: AuditChain::of(data_class),
        seq: 1,
        occurred_at: header.occurred_at,
        data_class,
        event_type: event.event_type().to_owned(),
        event_version: version,
        subject: event.subject(),
        payload: Some(payload),
        payload_digest: header.payload_digest,
        prev_hash: GENESIS,
        hash,
    })
}

fn head(hash: Hash) -> ChainHead {
    ChainHead {
        seq: 1,
        hash,
        anchor_seq: 1,
        anchor_prev_hash: GENESIS,
    }
}

fn verdict(tenant: &TenantId, entry: &StoredEntry) -> Result<(), String> {
    ChainVerifier::new(tenant, entry.chain, &head(entry.hash))
        .check(entry)
        .map_err(|error| error.to_string())
}

#[test]
fn a_token_entry_of_version_1_keeps_its_digest_and_verifies() -> TestResult {
    let payload = token_created(None);
    let event: AuditEvent = serde_json::from_value(payload.clone())?;
    let fields = [("actor", SUBJECT), ("subject", SUBJECT), ("token_id", ID)];
    assert_eq!(
        payload_bytes(&event)?,
        encoded("api_token_created", &fields)?
    );
    assert_eq!(serde_json::to_value(&event)?, payload);

    let tenant = TenantId::new("tenant-a")?;
    let mut entry = first_entry(&tenant, 1, DataClass::Security, payload)?;
    assert_eq!(verdict(&tenant, &entry), Ok(()));

    entry.payload = Some(token_created(Some(&["notes:read"])));
    assert_eq!(
        verdict(&tenant, &entry),
        Err("entry 1: payload does not match its digest".to_owned())
    );
    Ok(())
}

#[test]
fn a_consent_entry_of_version_1_verifies_in_the_privacy_class() -> TestResult {
    let payload = json!({
        "type": "consent_changed",
        "subject": SUBJECT,
        "purpose": "analytics",
        "policy_version": "2026-11",
        "change": "withdrawn",
    });
    let event: AuditEvent = serde_json::from_value(payload.clone())?;
    let fields = [
        ("subject", SUBJECT),
        ("purpose", "analytics"),
        ("policy_version", "2026-11"),
        ("change", "withdrawn"),
    ];
    assert_eq!(payload_bytes(&event)?, encoded("consent_changed", &fields)?);

    let tenant = TenantId::new("tenant-a")?;
    for (version, class, verifies) in [
        (1, DataClass::Privacy, true),
        (1, DataClass::Consent, false),
        (EVENT_VERSION, DataClass::Consent, true),
        (EVENT_VERSION, DataClass::Privacy, false),
    ] {
        let entry = first_entry(&tenant, version, class, payload.clone())?;
        assert_eq!(
            verdict(&tenant, &entry).is_ok(),
            verifies,
            "{version} {class:?}"
        );
    }
    Ok(())
}

#[test]
fn a_changed_version_breaks_the_chain() -> TestResult {
    let tenant = TenantId::new("tenant-a")?;
    let mut entry = first_entry(&tenant, 1, DataClass::Security, token_created(None))?;
    entry.event_version = 2;
    assert_eq!(
        verdict(&tenant, &entry),
        Err("entry 1: hash does not match its content".to_owned())
    );
    Ok(())
}

#[test]
fn permissions_of_a_token_are_sorted_and_part_of_the_digest() -> TestResult {
    let event: AuditEvent =
        serde_json::from_value(token_created(Some(&["notes:write", "notes:read"])))?;
    let fields = [
        ("actor", SUBJECT),
        ("subject", SUBJECT),
        ("token_id", ID),
        ("permissions", "notes:read,notes:write"),
    ];
    assert_eq!(
        payload_bytes(&event)?,
        encoded("api_token_created", &fields)?
    );

    let tenant = TenantId::new("tenant-a")?;
    let written = token_created(Some(&["notes:read"]));
    let mut entry = first_entry(&tenant, EVENT_VERSION, DataClass::Security, written)?;
    assert_eq!(verdict(&tenant, &entry), Ok(()));
    for edited in [None, Some(["notes:write"].as_slice())] {
        entry.payload = Some(token_created(edited));
        assert_eq!(
            verdict(&tenant, &entry),
            Err("entry 1: payload does not match its digest".to_owned())
        );
    }
    Ok(())
}

#[test]
fn a_grant_change_follows_the_documented_encoding() -> TestResult {
    let subject = subject()?;
    for (change, name, permissions) in [
        (GrantChange::Created, "created", "notes:read"),
        (GrantChange::Changed, "changed", "notes:read,tags:read"),
        (GrantChange::Revoked, "revoked", ""),
        (GrantChange::Reconnected, "reconnected", "notes:read"),
    ] {
        let codes = permissions
            .split(',')
            .filter(|code| !code.is_empty())
            .map(Code::new)
            .collect::<Result<BTreeSet<_>, _>>()?;
        let event = AuditEvent::ClientGrantChanged {
            actor: Actor::Subject(subject),
            subject,
            grant_id: Uuid::parse_str(ID)?,
            change,
            permissions: codes.clone(),
            ask_first: None,
        };
        let fields = [
            ("actor", SUBJECT),
            ("subject", SUBJECT),
            ("grant_id", ID),
            ("change", name),
            ("permissions", permissions),
        ];
        assert_eq!(
            payload_bytes(&event)?,
            encoded("client_grant_changed", &fields)?
        );
        assert_eq!(event.data_class(), DataClass::Security);
        assert_eq!(event.subject(), Some(subject));
        assert_eq!(
            serde_json::to_value(&event)?,
            json!({
                "type": "client_grant_changed",
                "actor": {"kind": "subject", "subject": SUBJECT},
                "subject": SUBJECT,
                "grant_id": ID,
                "change": name,
                "permissions": codes,
            })
        );
    }
    Ok(())
}

#[test]
fn entries_of_version_2_keep_their_digest_and_entries_of_version_3_record_the_questions()
-> TestResult {
    let grant = json!({
        "type": "client_grant_changed",
        "actor": {"kind": "subject", "subject": SUBJECT},
        "subject": SUBJECT,
        "grant_id": ID,
        "change": "changed",
        "permissions": ["notes:delete", "notes:read"],
    });
    let grant_fields = [
        ("actor", SUBJECT),
        ("subject", SUBJECT),
        ("grant_id", ID),
        ("change", "changed"),
        ("permissions", "notes:delete,notes:read"),
    ];
    let token_fields = [
        ("actor", SUBJECT),
        ("subject", SUBJECT),
        ("token_id", ID),
        ("permissions", "notes:delete,notes:read"),
    ];
    let token = token_created(Some(&["notes:delete", "notes:read"]));
    let tenant = TenantId::new("tenant-a")?;
    for (event_type, written, fields) in [
        ("client_grant_changed", grant, grant_fields.as_slice()),
        ("api_token_created", token, token_fields.as_slice()),
    ] {
        let event: AuditEvent = serde_json::from_value(written.clone())?;
        assert_eq!(payload_bytes(&event)?, encoded(event_type, fields)?);
        assert_eq!(serde_json::to_value(&event)?, written);
        let mut old = first_entry(&tenant, 2, DataClass::Security, written.clone())?;
        assert_eq!(verdict(&tenant, &old), Ok(()));

        let mut asking = written;
        asking["ask_first"] = json!(["notes:delete"]);
        let event: AuditEvent = serde_json::from_value(asking.clone())?;
        let mut fields = fields.to_vec();
        fields.push(("ask_first", "notes:delete"));
        assert_eq!(payload_bytes(&event)?, encoded(event_type, &fields)?);
        let new = first_entry(&tenant, 3, DataClass::Security, asking.clone())?;
        assert_eq!(verdict(&tenant, &new), Ok(()));

        old.payload = Some(asking);
        assert_eq!(
            verdict(&tenant, &old),
            Err("entry 1: payload does not match its digest".to_owned())
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_new_entry_has_version_3() -> TestResult {
    let tenant = TenantId::new("tenant-a")?;
    let event: AuditEvent = serde_json::from_value(token_created(Some(&["notes:read"])))?;
    let entry = MemoryAuditLog::new()
        .append(&tenant, &event, Timestamp::UNIX_EPOCH)
        .await?;
    assert_eq!(entry.event_version, 3);
    Ok(())
}
