//! A product's copy of who may use it in which hub organization.
//!
//! The copy never stores what an event says. An event stores a request in its receipt transaction,
//! and a job asks the hub. An answer counts for a person only when its read started after the
//! newest write about that person, so pages and events may overtake each other.

mod changes;
mod handler;
mod jobs;
mod postgres;
mod read;
#[cfg(feature = "test-support")]
mod test_support;

use std::{future::Future, time::Duration};

use baukit_jobs::{PostgresJobStore, StoreError};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{
    EventWriteGuard, HubError, OrganizationMemberPage, OrganizationRole, PlatformError,
    SubjectOrganizationPage,
};

pub use handler::MemberCopyHandler;
pub use jobs::{MEMBER_JOB_TYPES, MemberJobs, member_sweep};
#[cfg(feature = "test-support")]
pub use test_support::{FakeDirectory, HeldPage};

/// Creates the tables of [`MemberCopy`]. Copy it into a forward product migration, after the
/// migrations of baukit-jobs and baukit-erasure.
pub const PLATFORM_MEMBER_COPY_MIGRATION_SQL: &str =
    include_str!("../../../migrations/014_platform_member_copy.sql");

/// The two member reads of the hub. [`HubOrganizations`](super::HubOrganizations) implements it.
///
/// An answer must be at least as new as the moment of the call.
pub trait MemberDirectory: Send + Sync + 'static {
    /// One page of the people who can use the calling product in `organization`. A 404 with
    /// `platform_organization_not_found` counts as an organization without members.
    fn members(
        &self,
        organization: Uuid,
        cursor: Option<&str>,
    ) -> impl Future<Output = Result<OrganizationMemberPage, HubError>> + Send;

    /// One page of the organizations in which `subject` can use the calling product.
    fn organizations_for_subject(
        &self,
        subject: &str,
        cursor: Option<&str>,
    ) -> impl Future<Output = Result<SubjectOrganizationPage, HubError>> + Send;
}

/// Writes the changes of the copy into the product's own tables, in the same transaction.
pub trait MemberProjection: Send + Sync + 'static {
    /// Applies one change. The transaction already holds the locks of the copy, so lock product
    /// rows in here and nowhere before a call to [`MemberCopy`].
    ///
    /// An erasure does not come through here: the product deletes its rows of the person itself.
    fn apply(
        &self,
        connection: &mut PgConnection,
        change: &MemberChange<'_>,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send;
}

/// A product that reads the copy with [`MemberCopy::access`] and keeps no table of its own.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoProjection;

impl MemberProjection for NoProjection {
    async fn apply(&self, _: &mut PgConnection, _: &MemberChange<'_>) -> Result<(), sqlx::Error> {
        Ok(())
    }
}

/// One change of the copy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemberChange<'a> {
    /// The person can use the product in the organization, with this role.
    Listed {
        organization: Uuid,
        subject: &'a str,
        role: OrganizationRole,
    },
    /// The person could use the product in the organization and no longer can.
    Gone {
        organization: Uuid,
        subject: &'a str,
    },
}

/// The limits of [`MemberCopy`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemberCopySettings {
    /// Hub calls a minute that the copy may make over all processes that share the rate limit
    /// store. Keep it well below what the hub allows, because tickets and credits use the same
    /// allowance.
    pub calls_per_minute: u64,
    /// The largest organization that the copy lists. A listing takes one PostgreSQL lock per
    /// person, and the server has `max_locks_per_transaction * max_connections` of them for all
    /// sessions, 6,400 by default. A larger organization is not listed. The copy tries once an
    /// hour and writes an error to the log each time. People of events are still read one by one.
    pub max_members: usize,
    /// How long a listing counts before the sweep asks for a new one. It repairs what a lost event
    /// left behind.
    pub listing_interval: Duration,
    /// Stores nobody without an account in [`SubjectAccounts`](super::SubjectAccounts). Call
    /// [`MemberCopy::read_person`] after every sign-in that creates an account, because no event
    /// tells of the organizations that the person already had.
    pub only_local_accounts: bool,
}

impl Default for MemberCopySettings {
    fn default() -> Self {
        Self {
            calls_per_minute: 30,
            max_members: 1_000,
            listing_interval: Duration::from_hours(24),
            only_local_accounts: false,
        }
    }
}

/// What the copy knows about one person in one organization.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemberAccess {
    /// `None` when the person cannot use the product there.
    pub role: Option<OrganizationRole>,
    /// An event about this person waits for the answer of the hub, so `role` may be out of date.
    /// A product with strict rules refuses until it is `false`.
    pub read_pending: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum MemberCopyError {
    /// The hub refused the read or did not answer.
    #[error("member_read_failed")]
    Hub(#[from] HubError),
    /// The copy used its hub calls. The next one is free after `retry_after`.
    #[error("member_read_budget_spent")]
    BudgetSpent { retry_after: Duration },
    /// An organization has more members than [`MemberCopySettings::max_members`], or the hub does
    /// not stop sending pages about a person. Nothing was stored.
    #[error("organization_too_many_members")]
    TooManyMembers { limit: usize },
    /// Other writes about the same people overtook the read several times. Try again.
    #[error("member_read_contested")]
    Contested,
    /// The database, the hash keys of the erasure or the rate limit store failed. The log has the
    /// cause.
    #[error("member_copy_unavailable")]
    Unavailable,
}

impl From<PlatformError> for MemberCopyError {
    fn from(_: PlatformError) -> Self {
        Self::Unavailable
    }
}

impl From<sqlx::Error> for MemberCopyError {
    fn from(error: sqlx::Error) -> Self {
        super::postgres::storage(&error).into()
    }
}

impl From<StoreError> for MemberCopyError {
    fn from(error: StoreError) -> Self {
        tracing::warn!(
            error = error.without_values(),
            "member copy could not queue a job"
        );
        Self::Unavailable
    }
}

/// The copy, with the hub as `D`, the accounts of the product as `A`, its own tables as `P` and
/// the store of the call budget as `S`.
///
/// Give it to a [`MemberCopyHandler`] in the inbox and to [`MemberJobs`] in the worker.
pub struct MemberCopy<D, A, P, S> {
    jobs: PostgresJobStore,
    guard: EventWriteGuard<A>,
    directory: D,
    projection: P,
    budget: S,
    settings: MemberCopySettings,
}

impl<D, A, P, S> MemberCopy<D, A, P, S> {
    /// `jobs` holds the queue and the tables of the copy. Every process that calls the hub needs
    /// the same `budget`, for example one Redis store.
    pub const fn new(
        jobs: PostgresJobStore,
        guard: EventWriteGuard<A>,
        directory: D,
        projection: P,
        budget: S,
        settings: MemberCopySettings,
    ) -> Self {
        Self {
            jobs,
            guard,
            directory,
            projection,
            budget,
            settings,
        }
    }
}
