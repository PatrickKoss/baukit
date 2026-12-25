use std::sync::Arc;

use baukit_audit::{ActivityEntry, ActivityError, ActivityFilter, ActivityLog, FeedOwner};
use baukit_auth::{
    Principal,
    client_grant::{GrantOwner, GrantOwnerError},
};
use baukit_core::pagination::{Page, PageParams};
use thiserror::Error;

use super::{ActivityLabels, LabelSet, WantedLabels};

/// Reads the activity feed of the account behind a principal, with names.
///
/// `L` is the feed, for example `baukit_audit::PostgresActivityLog`. `N` names the ids. `O` is the
/// mapping from a principal to the account id that `baukit_auth::client_grant::GrantCheck` takes
/// too, so both read the rows of the same account.
pub struct ActivityService<L, N, O> {
    log: L,
    labels: N,
    owners: Arc<O>,
}

impl<L: Clone, N: Clone, O> Clone for ActivityService<L, N, O> {
    fn clone(&self) -> Self {
        Self {
            log: self.log.clone(),
            labels: self.labels.clone(),
            owners: Arc::clone(&self.owners),
        }
    }
}

#[derive(Debug, Error)]
pub(super) enum ReadError {
    #[error("the principal has no account")]
    UnknownAccount,
    #[error(transparent)]
    Account(#[from] GrantOwnerError),
    #[error(transparent)]
    Activity(#[from] ActivityError),
}

pub(super) struct NamedPage {
    pub(super) page: Page<ActivityEntry>,
    pub(super) labels: LabelSet,
}

impl<L, N, O> ActivityService<L, N, O> {
    /// Creates the service. The id that `owners` returns must be the id in
    /// [`FeedOwner::Account`].
    #[must_use]
    pub const fn new(log: L, labels: N, owners: Arc<O>) -> Self {
        Self {
            log,
            labels,
            owners,
        }
    }
}

impl<L: ActivityLog, N: ActivityLabels, O: GrantOwner> ActivityService<L, N, O> {
    pub(super) async fn read(
        &self,
        principal: &Principal,
        filter: &ActivityFilter,
        page: &PageParams,
    ) -> Result<NamedPage, ReadError> {
        let owner = self
            .owners
            .owner_of(principal)
            .await?
            .ok_or(ReadError::UnknownAccount)?;
        let page = self
            .log
            .list(FeedOwner::Account(owner), filter, page)
            .await?;
        let labels = self
            .labels
            .labels(owner, &WantedLabels::of(&page.items))
            .await?;
        Ok(NamedPage { page, labels })
    }
}
