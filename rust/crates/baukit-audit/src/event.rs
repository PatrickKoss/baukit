use std::{collections::BTreeSet, fmt};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::AuditError;

const MAX_TENANT_LEN: usize = 128;
const MAX_CODE_LEN: usize = 64;

/// The tenant that owns a chain. Every read and append is scoped to one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TenantId(String);

impl TenantId {
    /// # Errors
    ///
    /// [`AuditError::InvalidInput`] when `value` is empty or longer than 128 bytes.
    pub fn new(value: &str) -> Result<Self, AuditError> {
        if value.is_empty() || value.len() > MAX_TENANT_LEN {
            return Err(AuditError::InvalidInput("tenant id must be 1 to 128 bytes"));
        }
        Ok(Self(value.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TenantId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A pseudonymous subject id. The log never stores the account id it stands for; the mapping lives
/// in `baukit_audit_subjects` and erasure deletes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SubjectRef(Uuid);

impl SubjectRef {
    #[must_use]
    pub const fn from_uuid(value: Uuid) -> Self {
        Self(value)
    }

    #[must_use]
    pub const fn as_uuid(&self) -> Uuid {
        self.0
    }
}

/// A machine code such as a role, an admin action or a config key: lowercase ASCII letters,
/// digits and `._:-`, 1 to 64 bytes. Free text cannot carry personal data into the log.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Code(String);

impl Code {
    /// # Errors
    ///
    /// [`AuditError::InvalidInput`] when `value` is empty, too long or has other characters.
    pub fn new(value: &str) -> Result<Self, AuditError> {
        let allowed = |c: char| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | ':' | '-')
        };
        if value.is_empty() || value.len() > MAX_CODE_LEN || !value.chars().all(allowed) {
            return Err(AuditError::InvalidInput(
                "codes are 1 to 64 bytes of a-z, 0-9 and ._:-",
            ));
        }
        Ok(Self(value.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Code {
    type Error = AuditError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(&value)
    }
}

impl From<Code> for String {
    fn from(value: Code) -> Self {
        value.0
    }
}

/// Who caused an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "subject", rename_all = "snake_case")]
pub enum Actor {
    Subject(SubjectRef),
    System,
}

/// How a change reached the service. [`Actor`] names whose account it was, `Via` names the
/// credential. An unlisted credential is never reported as [`Self::Session`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum Via {
    /// The person, signed in with one of the product's own apps.
    Session,
    /// A personal access token, by its row id.
    ApiToken(Uuid),
    /// An OAuth client that the person connected, by the id of its grant.
    OauthClient(Uuid),
    /// The service itself, for example a scheduled job.
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginMethod {
    Oidc,
    Password,
    Passkey,
    MagicLink,
    ApiToken,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Succeeded,
    Denied,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleChange {
    Granted,
    Revoked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentChange {
    Granted,
    Withdrawn,
}

/// What happened to the connection between an account and an OAuth client.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantChange {
    /// The client made its first request.
    Created,
    /// The account set the permissions, the label or the expiry.
    Changed,
    Revoked,
    /// The account let a revoked or expired client in again, which gave the grant a new id.
    Reconnected,
}

/// The retention class of an entry. [`crate::RetentionPolicy`] maps each to a retention period.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DataClass {
    /// Sign-ins and credentials.
    Security,
    /// Data subject requests and consent: export, erasure, grants and withdrawals.
    Privacy,
    /// Roles, admin actions and configuration.
    Administration,
}

impl DataClass {
    pub const ALL: [Self; 3] = [Self::Security, Self::Privacy, Self::Administration];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Security => "security",
            Self::Privacy => "privacy",
            Self::Administration => "administration",
        }
    }

    /// # Errors
    ///
    /// [`AuditError::Corrupt`] for an unknown class name.
    pub fn parse(value: &str) -> Result<Self, AuditError> {
        Self::ALL
            .into_iter()
            .find(|class| class.as_str() == value)
            .ok_or(AuditError::Corrupt("unknown data class"))
    }
}

/// A typed audit event, schema version [`EVENT_VERSION`]. Events carry pseudonymous subject ids, opaque ids and
/// codes only: no tokens, secrets, IP addresses, user agents or free text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AuditEvent {
    Login {
        subject: SubjectRef,
        method: LoginMethod,
        outcome: Outcome,
    },
    RoleChanged {
        actor: Actor,
        subject: SubjectRef,
        role: Code,
        change: RoleChange,
    },
    ApiTokenCreated {
        actor: Actor,
        subject: SubjectRef,
        token_id: Uuid,
        /// What the token may do. `None` only in an entry of version 1, which did not record it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permissions: Option<BTreeSet<Code>>,
    },
    ApiTokenRevoked {
        actor: Actor,
        subject: SubjectRef,
        token_id: Uuid,
    },
    DataExported {
        actor: Actor,
        subject: SubjectRef,
        request_id: Uuid,
    },
    SubjectErased {
        actor: Actor,
        subject: SubjectRef,
        request_id: Uuid,
    },
    AdminAction {
        actor: Actor,
        action: Code,
        target: Option<Code>,
    },
    ConfigChanged {
        actor: Actor,
        key: Code,
    },
    /// A consent grant or withdrawal for one purpose under one policy version.
    ConsentChanged {
        subject: SubjectRef,
        purpose: Code,
        policy_version: Code,
        change: ConsentChange,
    },
    /// A read of a record holding a column classed `confidential-prototype` in the data inventory.
    ConfidentialRead {
        actor: Actor,
        table: Code,
        record_id: Uuid,
        purpose: Code,
    },
    /// A change of what an OAuth client may do for an account.
    ClientGrantChanged {
        actor: Actor,
        subject: SubjectRef,
        grant_id: Uuid,
        change: GrantChange,
        /// What the client may do after the change. A revoke leaves nothing.
        permissions: BTreeSet<Code>,
    },
}

/// The schema version of every entry this release writes. Entries of version 1 still verify.
pub const EVENT_VERSION: u32 = 2;

impl AuditEvent {
    #[must_use]
    pub const fn event_type(&self) -> &'static str {
        match self {
            Self::Login { .. } => "login",
            Self::RoleChanged { .. } => "role_changed",
            Self::ApiTokenCreated { .. } => "api_token_created",
            Self::ApiTokenRevoked { .. } => "api_token_revoked",
            Self::DataExported { .. } => "data_exported",
            Self::SubjectErased { .. } => "subject_erased",
            Self::AdminAction { .. } => "admin_action",
            Self::ConfigChanged { .. } => "config_changed",
            Self::ConsentChanged { .. } => "consent_changed",
            Self::ConfidentialRead { .. } => "confidential_read",
            Self::ClientGrantChanged { .. } => "client_grant_changed",
        }
    }

    #[must_use]
    pub const fn data_class(&self) -> DataClass {
        match self {
            Self::Login { .. }
            | Self::ApiTokenCreated { .. }
            | Self::ApiTokenRevoked { .. }
            | Self::ConfidentialRead { .. }
            | Self::ClientGrantChanged { .. } => DataClass::Security,
            Self::DataExported { .. }
            | Self::SubjectErased { .. }
            | Self::ConsentChanged { .. } => DataClass::Privacy,
            Self::RoleChanged { .. } | Self::AdminAction { .. } | Self::ConfigChanged { .. } => {
                DataClass::Administration
            }
        }
    }

    /// The subject the entry is about, stored in its own column so erasure can find it.
    #[must_use]
    pub const fn subject(&self) -> Option<SubjectRef> {
        match self {
            Self::Login { subject, .. }
            | Self::RoleChanged { subject, .. }
            | Self::ApiTokenCreated { subject, .. }
            | Self::ApiTokenRevoked { subject, .. }
            | Self::DataExported { subject, .. }
            | Self::SubjectErased { subject, .. }
            | Self::ConsentChanged { subject, .. }
            | Self::ClientGrantChanged { subject, .. } => Some(*subject),
            Self::AdminAction { actor, .. }
            | Self::ConfigChanged { actor, .. }
            | Self::ConfidentialRead { actor, .. } => match actor {
                Actor::Subject(subject) => Some(*subject),
                Actor::System => None,
            },
        }
    }
}
