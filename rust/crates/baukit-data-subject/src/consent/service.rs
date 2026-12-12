use std::sync::Arc;

use baukit_core::clock::{Clock, SystemClock};
use jiff::Timestamp;

use super::{
    ConsentChange, ConsentDecision, ConsentError, ConsentPolicy, ConsentRecord, ConsentSource,
    PolicyVersion, Purpose, current_consents,
};

/// The port for consent storage. History is append-only and every read names the account.
pub trait ConsentStore: Send + Sync {
    /// Appends each of `changes` whose decision or policy version differs from the latest record
    /// of `account` for that purpose, at `at`, all or none, and returns how many it appended.
    /// Concurrent calls for one account serialize, so a repeated decision is never stored twice.
    fn record(
        &self,
        account: &str,
        changes: &[ConsentChange],
        at: Timestamp,
    ) -> impl Future<Output = Result<usize, ConsentError>> + Send;

    /// Every record of `account`, in append order.
    fn history(
        &self,
        account: &str,
    ) -> impl Future<Output = Result<Vec<ConsentRecord>, ConsentError>> + Send;
}

/// Applies a [`ConsentPolicy`] to decisions before they reach the [`ConsentStore`].
///
/// `C` is the [`Clock`] the HTTP routes record decisions at; see [`Self::with_clock`].
pub struct ConsentService<S, C = SystemClock> {
    store: S,
    policy: Arc<ConsentPolicy>,
    clock: C,
}

impl<S: Clone, C: Clone> Clone for ConsentService<S, C> {
    fn clone(&self) -> Self {
        Self {
            store: self.store.clone(),
            policy: Arc::clone(&self.policy),
            clock: self.clock.clone(),
        }
    }
}

impl<S: ConsentStore> ConsentService<S> {
    /// A service over `store` that enforces `policy` on the system clock.
    pub fn new(store: S, policy: ConsentPolicy) -> Self {
        Self {
            store,
            policy: Arc::new(policy),
            clock: SystemClock,
        }
    }
}

impl<S: ConsentStore, C: Clock> ConsentService<S, C> {
    /// Reads the time of each decision the HTTP routes record from `clock`.
    #[must_use]
    pub fn with_clock<D: Clock>(self, clock: D) -> ConsentService<S, D> {
        ConsentService {
            store: self.store,
            policy: self.policy,
            clock,
        }
    }

    /// The clock the HTTP routes record decisions at.
    pub const fn clock(&self) -> &C {
        &self.clock
    }

    /// The policy this service enforces.
    pub fn policy(&self) -> &ConsentPolicy {
        &self.policy
    }

    /// The latest decision per purpose for `account`.
    ///
    /// # Errors
    ///
    /// [`ConsentError::Store`] or [`ConsentError::Corrupt`] from the store.
    pub async fn current(&self, account: &str) -> Result<Vec<ConsentRecord>, ConsentError> {
        Ok(current_consents(&self.store.history(account).await?))
    }

    /// Every decision of `account`, oldest first. This is the export and the proof of consent.
    ///
    /// # Errors
    ///
    /// [`ConsentError::Store`] or [`ConsentError::Corrupt`] from the store.
    pub async fn history(&self, account: &str) -> Result<Vec<ConsentRecord>, ConsentError> {
        self.store.history(account).await
    }

    /// Records the account's own decision. With `global_privacy_control` set, the request's
    /// opt-outs are recorded first and a grant for a covered purpose is refused.
    ///
    /// # Errors
    ///
    /// The policy errors of [`ConsentPolicy::check`],
    /// [`ConsentError::ConflictsWithGlobalPrivacyControl`], and store errors.
    pub async fn decide(
        &self,
        account: &str,
        purpose: Purpose,
        decision: ConsentDecision,
        policy_version: PolicyVersion,
        global_privacy_control: bool,
        at: Timestamp,
    ) -> Result<Vec<ConsentRecord>, ConsentError> {
        self.policy.check(&purpose, &policy_version)?;
        if global_privacy_control
            && decision == ConsentDecision::Granted
            && self.policy.covered_by_global_privacy_control(&purpose)
        {
            return Err(ConsentError::ConflictsWithGlobalPrivacyControl);
        }
        let mut history = self.store.history(account).await?;
        let mut changes = if global_privacy_control {
            self.policy
                .global_privacy_control_withdrawals(&current_consents(&history))
        } else {
            Vec::new()
        };
        if changes.iter().all(|change| change.purpose != purpose) {
            changes.push(ConsentChange {
                purpose,
                decision,
                policy_version,
                source: ConsentSource::User,
            });
        }
        self.store.record(account, &changes, at).await?;
        history.extend(
            changes
                .into_iter()
                .map(|change| ConsentRecord::new(change, at)),
        );
        Ok(current_consents(&history))
    }

    /// Records the opt-outs of a `Sec-GPC: 1` request and returns how many were new.
    ///
    /// # Errors
    ///
    /// Store errors.
    pub async fn honour_global_privacy_control(
        &self,
        account: &str,
        at: Timestamp,
    ) -> Result<usize, ConsentError> {
        let current = self.current(account).await?;
        let changes = self.policy.global_privacy_control_withdrawals(&current);
        if changes.is_empty() {
            return Ok(0);
        }
        self.store.record(account, &changes, at).await
    }
}
