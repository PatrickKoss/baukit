use jiff::Timestamp;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::{
    AuditError, AuditEvent, DataClass, SubjectRef, TenantId,
    event::{Actor, ConsentChange, LoginMethod, Outcome, RoleChange},
};

/// A SHA-256 digest.
pub type Hash = [u8; 32];

/// The `prev_hash` of a tenant's first entry.
pub const GENESIS: Hash = [0; 32];

const ENTRY_DOMAIN: &[u8] = b"baukit-audit/entry/v1";
const PAYLOAD_DOMAIN: &[u8] = b"baukit-audit/payload/v1";
const ABSENT: u8 = 0;
const PRESENT: u8 = 1;

/// The fields of one entry that the chain hash covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryHeader<'a> {
    pub tenant: &'a TenantId,
    pub seq: u64,
    pub occurred_at: Timestamp,
    pub data_class: DataClass,
    pub event_type: &'a str,
    pub event_version: u32,
    pub subject: Option<SubjectRef>,
    pub payload_digest: Hash,
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), AuditError> {
    let len = u32::try_from(bytes.len()).map_err(|_| AuditError::InvalidInput("field too long"))?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

/// The canonical payload bytes: the domain tag, then each field as name, presence byte and value.
///
/// # Errors
///
/// [`AuditError::InvalidInput`] when a field is longer than `u32::MAX` bytes.
pub fn payload_bytes(event: &AuditEvent) -> Result<Vec<u8>, AuditError> {
    let mut out = Vec::new();
    put_bytes(&mut out, PAYLOAD_DOMAIN)?;
    put_bytes(&mut out, event.event_type().as_bytes())?;
    for (name, value) in payload_fields(event) {
        put_bytes(&mut out, name.as_bytes())?;
        match value {
            Some(value) => {
                out.push(PRESENT);
                put_bytes(&mut out, value.as_bytes())?;
            }
            None => out.push(ABSENT),
        }
    }
    Ok(out)
}

/// SHA-256 of [`payload_bytes`].
///
/// # Errors
///
/// See [`payload_bytes`].
pub fn payload_digest(event: &AuditEvent) -> Result<Hash, AuditError> {
    Ok(Sha256::digest(payload_bytes(event)?).into())
}

/// The canonical entry bytes the chain hash covers.
///
/// # Errors
///
/// [`AuditError::InvalidInput`] when a field is longer than `u32::MAX` bytes.
pub fn entry_bytes(header: &EntryHeader<'_>) -> Result<Vec<u8>, AuditError> {
    let mut out = Vec::new();
    put_bytes(&mut out, ENTRY_DOMAIN)?;
    put_bytes(&mut out, header.tenant.as_str().as_bytes())?;
    out.extend_from_slice(&header.seq.to_be_bytes());
    out.extend_from_slice(&micros(header.occurred_at).to_be_bytes());
    put_bytes(&mut out, header.data_class.as_str().as_bytes())?;
    put_bytes(&mut out, header.event_type.as_bytes())?;
    out.extend_from_slice(&header.event_version.to_be_bytes());
    match header.subject {
        Some(subject) => {
            out.push(PRESENT);
            out.extend_from_slice(subject.as_uuid().as_bytes());
        }
        None => out.push(ABSENT),
    }
    out.extend_from_slice(&header.payload_digest);
    Ok(out)
}

/// `SHA-256(prev_hash || entry_bytes(header))`.
///
/// # Errors
///
/// See [`entry_bytes`].
pub fn chain_hash(prev_hash: &Hash, header: &EntryHeader<'_>) -> Result<Hash, AuditError> {
    let mut hasher = Sha256::new();
    hasher.update(prev_hash);
    hasher.update(entry_bytes(header)?);
    Ok(hasher.finalize().into())
}

/// Microseconds since the Unix epoch, the precision PostgreSQL stores.
#[must_use]
pub fn micros(at: Timestamp) -> i64 {
    at.as_microsecond()
}

fn actor(actor: Actor) -> Option<String> {
    match actor {
        Actor::Subject(subject) => Some(subject.as_uuid().hyphenated().to_string()),
        Actor::System => None,
    }
}

fn subject(subject: SubjectRef) -> Option<String> {
    Some(subject.as_uuid().hyphenated().to_string())
}

const fn method(method: LoginMethod) -> &'static str {
    match method {
        LoginMethod::Oidc => "oidc",
        LoginMethod::Password => "password",
        LoginMethod::Passkey => "passkey",
        LoginMethod::MagicLink => "magic_link",
        LoginMethod::ApiToken => "api_token",
    }
}

const fn outcome(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Succeeded => "succeeded",
        Outcome::Denied => "denied",
    }
}

const fn change(change: RoleChange) -> &'static str {
    match change {
        RoleChange::Granted => "granted",
        RoleChange::Revoked => "revoked",
    }
}

const fn consent(change: ConsentChange) -> &'static str {
    match change {
        ConsentChange::Granted => "granted",
        ConsentChange::Withdrawn => "withdrawn",
    }
}

fn some(value: &str) -> Option<String> {
    Some(value.to_owned())
}

fn id(value: Uuid) -> Option<String> {
    Some(value.hyphenated().to_string())
}

fn actor_subject_id(
    by: Actor,
    who: SubjectRef,
    id_name: &'static str,
    value: Uuid,
) -> Vec<(&'static str, Option<String>)> {
    vec![
        ("actor", actor(by)),
        ("subject", subject(who)),
        (id_name, id(value)),
    ]
}

fn payload_fields(event: &AuditEvent) -> Vec<(&'static str, Option<String>)> {
    match event {
        AuditEvent::Login {
            subject: who,
            method: how,
            outcome: result,
        } => vec![
            ("subject", subject(*who)),
            ("method", some(method(*how))),
            ("outcome", some(outcome(*result))),
        ],
        AuditEvent::RoleChanged {
            actor: by,
            subject: who,
            role,
            change: what,
        } => vec![
            ("actor", actor(*by)),
            ("subject", subject(*who)),
            ("role", some(role.as_str())),
            ("change", some(change(*what))),
        ],
        AuditEvent::ApiTokenCreated {
            actor: by,
            subject: who,
            token_id,
        }
        | AuditEvent::ApiTokenRevoked {
            actor: by,
            subject: who,
            token_id,
        } => actor_subject_id(*by, *who, "token_id", *token_id),
        AuditEvent::DataExported {
            actor: by,
            subject: who,
            request_id,
        }
        | AuditEvent::SubjectErased {
            actor: by,
            subject: who,
            request_id,
        } => actor_subject_id(*by, *who, "request_id", *request_id),
        AuditEvent::AdminAction {
            actor: by,
            action,
            target,
        } => vec![
            ("actor", actor(*by)),
            ("action", some(action.as_str())),
            (
                "target",
                target.as_ref().map(|code| code.as_str().to_owned()),
            ),
        ],
        AuditEvent::ConfigChanged { actor: by, key } => {
            vec![("actor", actor(*by)), ("key", some(key.as_str()))]
        }
        AuditEvent::ConsentChanged {
            subject: who,
            purpose,
            policy_version,
            change: what,
        } => vec![
            ("subject", subject(*who)),
            ("purpose", some(purpose.as_str())),
            ("policy_version", some(policy_version.as_str())),
            ("change", some(consent(*what))),
        ],
        AuditEvent::ConfidentialRead {
            actor: by,
            table,
            record_id,
            purpose,
        } => vec![
            ("actor", actor(*by)),
            ("table", some(table.as_str())),
            ("record_id", id(*record_id)),
            ("purpose", some(purpose.as_str())),
        ],
    }
}
