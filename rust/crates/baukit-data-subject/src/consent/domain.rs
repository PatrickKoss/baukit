use std::{collections::BTreeMap, fmt};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

const MAX_CODE_LEN: usize = 64;

fn is_code(value: &str) -> bool {
    let allowed = |c: char| {
        c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | ':' | '-')
    };
    !value.is_empty() && value.len() <= MAX_CODE_LEN && value.chars().all(allowed)
}

/// A processing purpose such as `analytics` or `sale`: 1 to 64 bytes of `a-z`, `0-9` and
/// `._:-`, the same alphabet as an audit code.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Purpose(String);

impl Purpose {
    /// # Errors
    ///
    /// [`ConsentError::InvalidPurpose`] when `value` is empty, too long or has other characters.
    pub fn new(value: &str) -> Result<Self, ConsentError> {
        if is_code(value) {
            Ok(Self(value.to_owned()))
        } else {
            Err(ConsentError::InvalidPurpose)
        }
    }

    /// The purpose code.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Purpose {
    type Error = ConsentError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(&value)
    }
}

impl From<Purpose> for String {
    fn from(value: Purpose) -> Self {
        value.0
    }
}

impl fmt::Display for Purpose {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The version of the privacy policy a decision was made under, in the [`Purpose`] alphabet.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PolicyVersion(String);

impl PolicyVersion {
    /// # Errors
    ///
    /// [`ConsentError::InvalidPolicyVersion`] when `value` is empty, too long or has other
    /// characters.
    pub fn new(value: &str) -> Result<Self, ConsentError> {
        if is_code(value) {
            Ok(Self(value.to_owned()))
        } else {
            Err(ConsentError::InvalidPolicyVersion)
        }
    }

    /// The version code.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for PolicyVersion {
    type Error = ConsentError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(&value)
    }
}

impl From<PolicyVersion> for String {
    fn from(value: PolicyVersion) -> Self {
        value.0
    }
}

/// A grant or a withdrawal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentDecision {
    /// The account agreed to the purpose.
    Granted,
    /// The account withdrew or refused consent.
    Withdrawn,
}

impl ConsentDecision {
    /// The stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Granted => "granted",
            Self::Withdrawn => "withdrawn",
        }
    }

    /// # Errors
    ///
    /// [`ConsentError::Corrupt`] for an unknown name.
    pub fn parse(value: &str) -> Result<Self, ConsentError> {
        [Self::Granted, Self::Withdrawn]
            .into_iter()
            .find(|decision| decision.as_str() == value)
            .ok_or(ConsentError::Corrupt("unknown consent decision"))
    }
}

/// Where a decision came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentSource {
    /// The account chose it in the product.
    User,
    /// The browser sent `Sec-GPC: 1`, an opt-out of sale and sharing under the CCPA.
    GlobalPrivacyControl,
}

impl ConsentSource {
    /// The stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::GlobalPrivacyControl => "global_privacy_control",
        }
    }

    /// # Errors
    ///
    /// [`ConsentError::Corrupt`] for an unknown name.
    pub fn parse(value: &str) -> Result<Self, ConsentError> {
        [Self::User, Self::GlobalPrivacyControl]
            .into_iter()
            .find(|source| source.as_str() == value)
            .ok_or(ConsentError::Corrupt("unknown consent source"))
    }
}

/// One decision to append.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsentChange {
    /// The purpose the decision is about.
    pub purpose: Purpose,
    /// Grant or withdrawal.
    pub decision: ConsentDecision,
    /// The policy version the account saw.
    pub policy_version: PolicyVersion,
    /// Who made the decision.
    pub source: ConsentSource,
}

/// One stored decision. The history of an account is the proof of consent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsentRecord {
    /// The purpose the decision is about.
    pub purpose: Purpose,
    /// Grant or withdrawal.
    pub decision: ConsentDecision,
    /// The policy version the account saw.
    pub policy_version: PolicyVersion,
    /// Who made the decision.
    pub source: ConsentSource,
    /// When the store appended it.
    pub recorded_at: Timestamp,
}

impl ConsentRecord {
    /// The record `change` becomes when appended at `at`.
    #[must_use]
    pub fn new(change: ConsentChange, at: Timestamp) -> Self {
        Self {
            purpose: change.purpose,
            decision: change.decision,
            policy_version: change.policy_version,
            source: change.source,
            recorded_at: at,
        }
    }
}

/// The latest record per purpose, ordered by purpose. Records with the same timestamp keep the
/// one that comes last in `history`, which stores return in append order.
#[must_use]
pub fn current_consents(history: &[ConsentRecord]) -> Vec<ConsentRecord> {
    let mut latest: BTreeMap<&Purpose, &ConsentRecord> = BTreeMap::new();
    for record in history {
        let newer = latest
            .get(&record.purpose)
            .is_none_or(|seen| seen.recorded_at <= record.recorded_at);
        if newer {
            latest.insert(&record.purpose, record);
        }
    }
    latest.into_values().cloned().collect()
}

/// Why a consent read or change failed.
#[derive(Debug, thiserror::Error)]
pub enum ConsentError {
    /// A purpose outside the code alphabet.
    #[error("purposes are 1 to 64 bytes of a-z, 0-9 and ._:-")]
    InvalidPurpose,
    /// A policy version outside the code alphabet.
    #[error("policy versions are 1 to 64 bytes of a-z, 0-9 and ._:-")]
    InvalidPolicyVersion,
    /// The purpose is not in the policy.
    #[error("the purpose is not in the consent policy")]
    UnknownPurpose,
    /// The purpose needs no consent, so a decision about it means nothing.
    #[error("the purpose is exempt from consent")]
    ExemptPurpose,
    /// The decision names a policy version other than the current one.
    #[error("the policy version is not the current one")]
    StalePolicyVersion,
    /// A grant for a purpose the same request opts out of with Global Privacy Control.
    #[error("the request opts out of this purpose with Global Privacy Control")]
    ConflictsWithGlobalPrivacyControl,
    /// An invalid policy configuration.
    #[error("invalid consent policy: {0}")]
    InvalidPolicy(&'static str),
    /// A stored row the domain cannot read.
    #[error("corrupt consent record: {0}")]
    Corrupt(&'static str),
    /// The store failed.
    #[error("consent store failed")]
    Store(#[source] Box<dyn std::error::Error + Send + Sync>),
}
