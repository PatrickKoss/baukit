use std::collections::BTreeSet;

use uuid::Uuid;

use crate::{
    Actor, AuditEvent, BillingChange, Code, ConsentChange, GrantChange, LoginMethod, Outcome,
    RoleChange, SubjectRef,
};

/// A field name and its value, `None` when it is absent.
type Field = (&'static str, Option<String>);

fn actor_id(actor: Actor) -> Option<String> {
    match actor {
        Actor::Subject(subject) => Some(subject.as_uuid().hyphenated().to_string()),
        Actor::System => None,
    }
}

fn subject_id(subject: SubjectRef) -> Option<String> {
    Some(subject.as_uuid().hyphenated().to_string())
}

const fn method_name(method: LoginMethod) -> &'static str {
    match method {
        LoginMethod::Oidc => "oidc",
        LoginMethod::Password => "password",
        LoginMethod::Passkey => "passkey",
        LoginMethod::MagicLink => "magic_link",
        LoginMethod::ApiToken => "api_token",
    }
}

const fn outcome_name(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Succeeded => "succeeded",
        Outcome::Denied => "denied",
    }
}

const fn role_change(change: RoleChange) -> &'static str {
    match change {
        RoleChange::Granted => "granted",
        RoleChange::Revoked => "revoked",
    }
}

const fn consent_change(change: ConsentChange) -> &'static str {
    match change {
        ConsentChange::Granted => "granted",
        ConsentChange::Withdrawn => "withdrawn",
    }
}

const fn billing_change(change: BillingChange) -> &'static str {
    match change {
        BillingChange::Purchased => "purchased",
        BillingChange::Renewed => "renewed",
        BillingChange::PlanChanged => "plan_changed",
        BillingChange::Refunded => "refunded",
        BillingChange::Cancelled => "cancelled",
    }
}

const fn grant_change(change: GrantChange) -> &'static str {
    match change {
        GrantChange::Created => "created",
        GrantChange::Changed => "changed",
        GrantChange::Revoked => "revoked",
        GrantChange::Reconnected => "reconnected",
    }
}

fn list(values: &BTreeSet<Code>) -> Option<String> {
    let sorted: Vec<_> = values.iter().map(Code::as_str).collect();
    Some(sorted.join(","))
}

/// A list that an older version did not record.
fn recorded(name: &'static str, values: Option<&BTreeSet<Code>>) -> Option<Field> {
    values.map(|codes| (name, list(codes)))
}

fn some(value: &str) -> Option<String> {
    Some(value.to_owned())
}

fn id(value: Uuid) -> Option<String> {
    Some(value.hyphenated().to_string())
}

/// The fields of `event` in the order the canonical payload lists them. A new field of an existing event
/// is left out when an older version did not have it, so that the entry keeps its digest.
pub(crate) fn payload_fields(event: &AuditEvent) -> Vec<Field> {
    let mut fields = people(event);
    fields.extend(details(event));
    fields
}

fn people(event: &AuditEvent) -> Vec<Field> {
    match event {
        AuditEvent::Login { subject, .. }
        | AuditEvent::ConsentChanged { subject, .. }
        | AuditEvent::BillingChanged { subject, .. } => {
            vec![("subject", subject_id(*subject))]
        }
        AuditEvent::RoleChanged { actor, subject, .. }
        | AuditEvent::ApiTokenCreated { actor, subject, .. }
        | AuditEvent::ApiTokenRevoked { actor, subject, .. }
        | AuditEvent::DataExported { actor, subject, .. }
        | AuditEvent::SubjectErased { actor, subject, .. }
        | AuditEvent::ClientGrantChanged { actor, subject, .. } => vec![
            ("actor", actor_id(*actor)),
            ("subject", subject_id(*subject)),
        ],
        AuditEvent::AdminAction { actor, .. }
        | AuditEvent::ConfigChanged { actor, .. }
        | AuditEvent::ConfidentialRead { actor, .. } => vec![("actor", actor_id(*actor))],
    }
}

fn details(event: &AuditEvent) -> Vec<Field> {
    match event {
        AuditEvent::Login {
            method, outcome, ..
        } => vec![
            ("method", some(method_name(*method))),
            ("outcome", some(outcome_name(*outcome))),
        ],
        AuditEvent::RoleChanged { role, change, .. } => vec![
            ("role", some(role.as_str())),
            ("change", some(role_change(*change))),
        ],
        AuditEvent::ApiTokenCreated {
            token_id,
            permissions,
            ask_first,
            ..
        } => std::iter::once(("token_id", id(*token_id)))
            .chain(recorded("permissions", permissions.as_ref()))
            .chain(recorded("ask_first", ask_first.as_ref()))
            .collect(),
        AuditEvent::ApiTokenRevoked { token_id, .. } => vec![("token_id", id(*token_id))],
        AuditEvent::DataExported { request_id, .. }
        | AuditEvent::SubjectErased { request_id, .. } => vec![("request_id", id(*request_id))],
        AuditEvent::AdminAction { action, target, .. } => vec![
            ("action", some(action.as_str())),
            (
                "target",
                target.as_ref().and_then(|code| some(code.as_str())),
            ),
        ],
        AuditEvent::ConfigChanged { key, .. } => vec![("key", some(key.as_str()))],
        AuditEvent::ConsentChanged {
            purpose,
            policy_version,
            change,
            given_at,
            ..
        } => [
            ("purpose", some(purpose.as_str())),
            ("policy_version", some(policy_version.as_str())),
            ("change", some(consent_change(*change))),
        ]
        .into_iter()
        .chain(given_at.map(|at| ("given_at", some(&at.to_string()))))
        .collect(),
        AuditEvent::BillingChanged {
            change, reference, ..
        } => vec![
            ("change", some(billing_change(*change))),
            ("reference", some(reference.as_str())),
        ],
        AuditEvent::ConfidentialRead {
            table,
            record_id,
            purpose,
            ..
        } => vec![
            ("table", some(table.as_str())),
            ("record_id", id(*record_id)),
            ("purpose", some(purpose.as_str())),
        ],
        AuditEvent::ClientGrantChanged {
            grant_id,
            change,
            permissions,
            ask_first,
            ..
        } => [
            ("grant_id", id(*grant_id)),
            ("change", some(grant_change(*change))),
            ("permissions", list(permissions)),
        ]
        .into_iter()
        .chain(recorded("ask_first", ask_first.as_ref()))
        .collect(),
    }
}
