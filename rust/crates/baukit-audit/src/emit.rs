use std::{collections::BTreeSet, fmt};

use jiff::Timestamp;
use uuid::Uuid;

use crate::{
    AuditError, BillingChange, BillingReference, Code, ConfidentialRead, ConsentChange,
    GrantChange, LoginMethod, Outcome, RoleChange,
};

/// An action to record, named by account ids. The adapter swaps each account id for its
/// pseudonym before anything reaches the chain.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AuditAction<'a> {
    Login {
        account: &'a str,
        method: LoginMethod,
        outcome: Outcome,
    },
    /// A role change on `account`. `actor` is `None` for the system.
    RoleChanged {
        actor: Option<&'a str>,
        account: &'a str,
        role: &'a Code,
        change: RoleChange,
    },
    ApiTokenCreated {
        account: &'a str,
        token_id: Uuid,
        permissions: &'a BTreeSet<Code>,
        /// The permissions the token has to ask for before it uses them.
        ask_first: &'a BTreeSet<Code>,
    },
    ApiTokenRevoked {
        account: &'a str,
        token_id: Uuid,
    },
    /// An export of `account`'s data, run by the system.
    DataExported {
        account: &'a str,
        request_id: Uuid,
    },
    /// An export of its own data that `account` asked for.
    OwnDataExported {
        account: &'a str,
        request_id: Uuid,
    },
    /// An erasure of `account`. `by_subject` is true when the account asked for it itself, and
    /// false for an operator or the system. The adapter forgets the pseudonym afterwards.
    SubjectErased {
        account: &'a str,
        request_id: Uuid,
        by_subject: bool,
    },
    /// A configuration change. `actor` is `None` for the system.
    ConfigChanged {
        actor: Option<&'a str>,
        key: &'a Code,
    },
    /// An account granted or withdrew consent.
    ConsentChanged(ChangedConsent<'a>),
    /// A purchase of an account or a later change to it.
    BillingChanged(ChangedBilling<'a>),
    /// A read of a [`crate::Confidential`] value.
    ConfidentialRead(ConfidentialRead<'a>),
    /// A change of what an OAuth client may do for an account.
    ClientGrantChanged(ChangedClientGrant<'a>),
}

/// The decision that [`AuditAction::ConsentChanged`] records.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ChangedConsent<'a> {
    pub account: &'a str,
    pub purpose: &'a Code,
    pub policy_version: &'a Code,
    pub change: ConsentChange,
    /// When the account gave the consent that it withdraws now.
    pub given_at: Option<Timestamp>,
}

/// The sale that [`AuditAction::BillingChanged`] records. The app that sells writes it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ChangedBilling<'a> {
    pub account: &'a str,
    pub change: BillingChange,
    /// The invoice or purchase.
    pub reference: &'a BillingReference,
}

/// The client grant that [`AuditAction::ClientGrantChanged`] records.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ChangedClientGrant<'a> {
    pub account: &'a str,
    pub grant_id: Uuid,
    pub change: GrantChange,
    /// What the client may do after the change. Empty after a revoke.
    pub permissions: &'a BTreeSet<Code>,
    /// The permissions the client has to ask for before it uses them. Empty after a revoke.
    pub ask_first: &'a BTreeSet<Code>,
}

impl AuditAction<'_> {
    /// The event type the action becomes.
    #[must_use]
    pub const fn event_type(&self) -> &'static str {
        match self {
            Self::Login { .. } => "login",
            Self::RoleChanged { .. } => "role_changed",
            Self::ApiTokenCreated { .. } => "api_token_created",
            Self::ApiTokenRevoked { .. } => "api_token_revoked",
            Self::DataExported { .. } | Self::OwnDataExported { .. } => "data_exported",
            Self::SubjectErased { .. } => "subject_erased",
            Self::ConfigChanged { .. } => "config_changed",
            Self::BillingChanged(_) => "billing_changed",
            Self::ConsentChanged(_) => "consent_changed",
            Self::ConfidentialRead(_) => "confidential_read",
            Self::ClientGrantChanged(_) => "client_grant_changed",
        }
    }
}

impl fmt::Debug for AuditAction<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AuditAction")
            .field("event_type", &self.event_type())
            .finish_non_exhaustive()
    }
}

/// The port services call when an audited action happens. Adapters map account ids to
/// pseudonyms and append to the tenant's chain.
pub trait AuditEvents: Send + Sync {
    fn record(
        &self,
        action: AuditAction<'_>,
        at: Timestamp,
    ) -> impl Future<Output = Result<(), AuditError>> + Send;
}

/// Records nothing. The default for services built without an audit log.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoAuditEvents;

impl AuditEvents for NoAuditEvents {
    async fn record(&self, _action: AuditAction<'_>, _at: Timestamp) -> Result<(), AuditError> {
        Ok(())
    }
}

#[cfg(feature = "postgres")]
mod transactional {
    use jiff::Timestamp;
    use sqlx::{PgConnection, PgPool, Postgres, Transaction};

    use super::{AuditAction, AuditEvents, NoAuditEvents};
    use crate::AuditError;

    /// [`AuditEvents`] for services that already hold a PostgreSQL transaction: the entry
    /// commits or rolls back with the change it records.
    pub trait TransactionalAuditEvents: AuditEvents {
        /// Begins the transaction of a change that [`Self::record_in`] records afterwards. A store that
        /// opens its own transaction calls it before its first statement, so an implementation can take
        /// a lock that must come before the rows of the change. The default only begins.
        fn begin(
            &self,
            pool: &PgPool,
        ) -> impl Future<Output = Result<Transaction<'static, Postgres>, AuditError>> + Send
        {
            async { Ok(pool.begin().await?) }
        }

        fn record_in(
            &self,
            connection: &mut PgConnection,
            action: AuditAction<'_>,
            at: Timestamp,
        ) -> impl Future<Output = Result<(), AuditError>> + Send;
    }

    impl TransactionalAuditEvents for NoAuditEvents {
        async fn record_in(
            &self,
            _connection: &mut PgConnection,
            _action: AuditAction<'_>,
            _at: Timestamp,
        ) -> Result<(), AuditError> {
            Ok(())
        }
    }
}

#[cfg(feature = "postgres")]
pub use transactional::TransactionalAuditEvents;
