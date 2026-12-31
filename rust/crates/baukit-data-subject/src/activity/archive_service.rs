use std::sync::Arc;

use baukit_audit::{
    ActivityError, ActivityPeriod, ActivityRequest, ActivityRequestError, ActivityRequester,
    ActivityRequests,
};
use baukit_auth::{
    Principal,
    client_grant::{GrantOwner, GrantOwnerError},
};
use baukit_core::pagination::Page;
use thiserror::Error;
use uuid::Uuid;

use super::{ActivityLabels, WantedLabels, service::NamedPage};

/// Lets the account behind a principal ask for its archived activity and read the result, with names.
///
/// `R` is for example `baukit_audit::PostgresActivityRequests`. `N` and `O` are the ones of
/// [`ActivityService`](super::ActivityService).
pub struct ActivityArchiveService<R, N, O> {
    requests: Arc<R>,
    labels: N,
    owners: Arc<O>,
}

impl<R, N: Clone, O> Clone for ActivityArchiveService<R, N, O> {
    fn clone(&self) -> Self {
        Self {
            requests: Arc::clone(&self.requests),
            labels: self.labels.clone(),
            owners: Arc::clone(&self.owners),
        }
    }
}

#[derive(Debug, Error)]
pub(super) enum ArchiveError {
    #[error("the principal has no account")]
    UnknownAccount,
    #[error(transparent)]
    Account(#[from] GrantOwnerError),
    #[error(transparent)]
    Request(#[from] ActivityRequestError),
}

impl From<ActivityError> for ArchiveError {
    fn from(error: ActivityError) -> Self {
        Self::Request(error.into())
    }
}

impl<R, N, O> ActivityArchiveService<R, N, O> {
    /// Creates the service. The id that `owners` returns must be the id in
    /// [`FeedOwner::Account`](baukit_audit::FeedOwner::Account).
    #[must_use]
    pub fn new(requests: R, labels: N, owners: Arc<O>) -> Self {
        Self {
            requests: Arc::new(requests),
            labels,
            owners,
        }
    }
}

impl<R: ActivityRequests, N: ActivityLabels, O: GrantOwner> ActivityArchiveService<R, N, O> {
    async fn account_of(&self, principal: &Principal) -> Result<Uuid, ArchiveError> {
        self.owners
            .owner_of(principal)
            .await?
            .ok_or(ArchiveError::UnknownAccount)
    }

    pub(super) async fn ask(
        &self,
        principal: &Principal,
        period: ActivityPeriod,
    ) -> Result<ActivityRequest, ArchiveError> {
        let requester = ActivityRequester {
            account: self.account_of(principal).await?,
            subject: principal.subject(),
        };
        Ok(self.requests.ask(requester, period).await?)
    }

    pub(super) async fn list(
        &self,
        principal: &Principal,
    ) -> Result<Vec<ActivityRequest>, ArchiveError> {
        let account = self.account_of(principal).await?;
        Ok(self.requests.list(account).await?)
    }

    pub(super) async fn read(
        &self,
        principal: &Principal,
        request: Uuid,
        number: u32,
    ) -> Result<Option<NamedPage>, ArchiveError> {
        let account = self.account_of(principal).await?;
        let Some(result) = self.requests.read(account, request, number).await? else {
            return Ok(None);
        };
        let wanted = WantedLabels::of(&result.entries);
        let labels = self.labels.labels(account, &wanted).await?;
        let page = Page {
            items: result.entries,
            next_cursor: result.next.map(|next| next.to_string()),
        };
        Ok(Some(NamedPage { page, labels }))
    }
}
