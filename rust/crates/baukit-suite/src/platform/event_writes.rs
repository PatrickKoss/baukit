use std::{collections::BTreeMap, future::Future};

use baukit_core::clock::{Clock, SystemClock};
use baukit_erasure::PostgresErasureStore;
use jiff::Timestamp;
use sqlx::PgConnection;

use super::postgres::{erasure, storage};
use super::{EventContext, PlatformError};

/// Tells [`EventWriteGuard`] whether an erased person came back.
pub trait SubjectAccounts: Send + Sync + 'static {
    /// Whether the product holds an account of `subject` now. Look for a row that only a sign-in
    /// creates and that the erasure deletes, such as the profile. When the suite subject is not
    /// the login subject, map it first.
    ///
    /// The guard asks only for subjects that were erased once, under their lock.
    fn has_account(
        &self,
        connection: &mut PgConnection,
        subject: &str,
    ) -> impl Future<Output = Result<bool, sqlx::Error>> + Send;
}

/// Keeps a hub event from writing rows for an erased person.
///
/// A [`super::PlatformEventHandler`] that stores rows about people calls [`Self::lock`] once and
/// writes through the [`SubjectWrites`] it gets. The erasure has to fence the suite subject. Name
/// it in [`baukit_erasure::ProductErasure::further_subjects`] when it is not the login itself.
#[derive(Clone)]
pub struct EventWriteGuard<A> {
    erasures: PostgresErasureStore,
    accounts: A,
}

impl<A: SubjectAccounts> EventWriteGuard<A> {
    #[must_use]
    pub fn new<C: Clock>(erasures: PostgresErasureStore<C>, accounts: A) -> Self {
        Self {
            erasures: erasures.with_clock(SystemClock),
            accounts,
        }
    }

    #[cfg(feature = "member-copy")]
    pub(super) const fn accounts(&self) -> &A {
        &self.accounts
    }

    /// Locks every one of `subjects` until the receipt transaction ends and decides for each
    /// whether the handler may write its rows. A running erasure ends first, and a later one waits
    /// and then deletes the rows.
    ///
    /// Someone who was never erased passes. An erased person passes after they came back, which
    /// takes an account in [`SubjectAccounts`] and information from after the erasure. What arrives
    /// between the erasure and the next sign-in is skipped for good, so ask the hub for the current
    /// state after a sign-in has created the account.
    ///
    /// `known_at` is the time of the information: `event.envelope().occurred_at` for the payload,
    /// and for an answer of the hub a time from before the call. Keep the clocks of the hub and
    /// the product in sync.
    ///
    /// Call it once per event, with all subjects and before the handler locks a row. Two events
    /// that name the same people then cannot deadlock.
    ///
    /// # Errors
    ///
    /// `PlatformError::Unavailable` when `context` has no PostgreSQL transaction, when the hash
    /// keys do not load, and when a query fails.
    pub async fn lock<'c>(
        &self,
        context: &'c mut EventContext<'_>,
        known_at: Timestamp,
        subjects: &[&str],
    ) -> Result<SubjectWrites<'c>, PlatformError> {
        let connection = context.postgres().ok_or(PlatformError::Unavailable)?;
        let erased = self
            .erasures
            .lock_and_find_erased(connection, subjects, known_at)
            .await
            .map_err(|error| erasure(&error))?;
        let mut admitted: BTreeMap<String, bool> = subjects
            .iter()
            .map(|subject| ((*subject).to_owned(), true))
            .collect();
        for person in erased {
            let returned = !person.outdated
                && self
                    .accounts
                    .has_account(connection, person.subject)
                    .await
                    .map_err(|error| storage(&error))?;
            if !returned {
                tracing::info!("a platform event writes no rows for an erased subject");
                admitted.insert(person.subject.to_owned(), false);
            }
        }
        Ok(SubjectWrites {
            connection,
            admitted,
        })
    }
}

/// The connection of the receipt transaction, given out for one person at a time.
///
/// It borrows the [`EventContext`], so `context.postgres()` is out of reach while it lives. Pass it
/// on to the code that writes, in place of the context.
pub struct SubjectWrites<'c> {
    connection: &'c mut PgConnection,
    admitted: BTreeMap<String, bool>,
}

impl SubjectWrites<'_> {
    /// The connection for the rows of `subject`, or `None` for an erased person whose rows the
    /// handler has to skip. Skip them and write the rest of the event.
    ///
    /// # Errors
    ///
    /// `PlatformError::Unavailable` when `subject` was not passed to [`EventWriteGuard::lock`].
    pub fn connection_for(
        &mut self,
        subject: &str,
    ) -> Result<Option<&mut PgConnection>, PlatformError> {
        match self.admitted.get(subject) {
            Some(true) => Ok(Some(&mut *self.connection)),
            Some(false) => Ok(None),
            None => {
                tracing::error!("an event handler writes for a subject it did not lock");
                Err(PlatformError::Unavailable)
            }
        }
    }

    /// The connection without a check, for deletes and for rows that name no person.
    pub fn unguarded(&mut self) -> &mut PgConnection {
        self.connection
    }
}
