use std::sync::{Arc, Mutex, PoisonError};

use jiff::Timestamp;

use crate::{
    AuditAction, AuditError, AuditEvents, ChangedBilling, ChangedClientGrant, ChangedConsent,
    ConfidentialRead,
};

/// One action a [`RecordingAuditEvents`] saw: its event type and every account id it named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedAction {
    pub event_type: &'static str,
    pub accounts: Vec<String>,
}

impl RecordedAction {
    fn from_action(action: &AuditAction<'_>) -> Self {
        let accounts = match *action {
            AuditAction::Login { account, .. }
            | AuditAction::ApiTokenCreated { account, .. }
            | AuditAction::ApiTokenRevoked { account, .. }
            | AuditAction::DataExported { account, .. }
            | AuditAction::OwnDataExported { account, .. }
            | AuditAction::SubjectErased { account, .. }
            | AuditAction::ConsentChanged(ChangedConsent { account, .. })
            | AuditAction::BillingChanged(ChangedBilling { account, .. })
            | AuditAction::ClientGrantChanged(ChangedClientGrant { account, .. }) => {
                vec![account.to_owned()]
            }
            AuditAction::RoleChanged { actor, account, .. } => actor
                .into_iter()
                .chain([account])
                .map(str::to_owned)
                .collect(),
            AuditAction::ConfigChanged { actor, .. }
            | AuditAction::ConfidentialRead(ConfidentialRead { actor, .. }) => {
                actor.into_iter().map(str::to_owned).collect()
            }
        };
        Self {
            event_type: action.event_type(),
            accounts,
        }
    }
}

/// An in-memory [`AuditEvents`] for tests of the services that emit actions.
#[derive(Clone, Debug, Default)]
pub struct RecordingAuditEvents {
    actions: Arc<Mutex<Vec<RecordedAction>>>,
}

impl RecordingAuditEvents {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Every action recorded so far, oldest first.
    #[must_use]
    pub fn actions(&self) -> Vec<RecordedAction> {
        self.actions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn push(&self, action: &AuditAction<'_>) {
        self.actions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(RecordedAction::from_action(action));
    }
}

impl AuditEvents for RecordingAuditEvents {
    async fn record(&self, action: AuditAction<'_>, _at: Timestamp) -> Result<(), AuditError> {
        self.push(&action);
        Ok(())
    }
}

#[cfg(feature = "postgres")]
impl crate::TransactionalAuditEvents for RecordingAuditEvents {
    async fn record_in(
        &self,
        _connection: &mut sqlx::PgConnection,
        action: AuditAction<'_>,
        _at: Timestamp,
    ) -> Result<(), AuditError> {
        self.push(&action);
        Ok(())
    }
}
