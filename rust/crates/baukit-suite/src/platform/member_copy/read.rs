use std::{collections::BTreeMap, time::Duration};

use baukit_ratelimit::{Quota, RateLimitStore};
use tokio::time::sleep;
use uuid::Uuid;

use super::{MemberCopy, MemberCopyError, MemberDirectory};
use crate::platform::{HubError, OrganizationError, OrganizationRole};

const BUDGET_KEY: &str = "platform-member-copy";
const BUDGET_PERIOD: Duration = Duration::from_mins(1);
const SHORTEST_WAIT: Duration = Duration::from_millis(10);

/// How long a read waits for a free call before its first page. A job then gives its place to
/// another one.
pub(super) const FIRST_PAGE_PATIENCE: Duration = Duration::from_secs(3);
/// How long a read waits for a free call once it holds pages that it would have to ask for again.
const NEXT_PAGE_PATIENCE: Duration = Duration::from_mins(1);

impl<D: MemberDirectory, A, P, S: RateLimitStore> MemberCopy<D, A, P, S> {
    /// Everybody whom the hub lists for `organization`.
    pub(super) async fn members_at_hub(
        &self,
        organization: Uuid,
    ) -> Result<BTreeMap<String, OrganizationRole>, MemberCopyError> {
        let mut members = BTreeMap::new();
        let mut cursor: Option<String> = None;
        for page_number in 0..=self.settings.max_members {
            self.take_call(page_number).await?;
            let page = match self
                .directory
                .members(organization, cursor.as_deref())
                .await
            {
                Ok(page) => page,
                Err(error) => match OrganizationError::from(error.clone()) {
                    OrganizationError::NotFound => return Ok(BTreeMap::new()),
                    _ => return Err(error.into()),
                },
            };
            for member in page.items {
                if member.suite_subject.is_empty() {
                    return Err(HubError::InvalidResponse.into());
                }
                members.insert(member.suite_subject, member.account_role);
            }
            if members.len() > self.settings.max_members {
                break;
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                return Ok(members);
            }
        }
        Err(self.too_many())
    }

    /// Every organization that the hub lists for `subject`.
    pub(super) async fn organizations_at_hub(
        &self,
        subject: &str,
    ) -> Result<BTreeMap<Uuid, OrganizationRole>, MemberCopyError> {
        let mut organizations = BTreeMap::new();
        let mut cursor: Option<String> = None;
        for page_number in 0..=self.settings.max_members {
            self.take_call(page_number).await?;
            let page = self
                .directory
                .organizations_for_subject(subject, cursor.as_deref())
                .await?;
            for item in page.items {
                organizations.insert(item.organization_id, item.account_role);
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                return Ok(organizations);
            }
        }
        Err(self.too_many())
    }

    const fn too_many(&self) -> MemberCopyError {
        MemberCopyError::TooManyMembers {
            limit: self.settings.max_members,
        }
    }

    async fn take_call(&self, page_number: usize) -> Result<(), MemberCopyError> {
        let mut patience = if page_number == 0 {
            FIRST_PAGE_PATIENCE
        } else {
            NEXT_PAGE_PATIENCE
        };
        let quota =
            Quota::new(self.settings.calls_per_minute, BUDGET_PERIOD, 0).map_err(|error| {
                tracing::error!(%error, "the call budget of the member copy is invalid");
                MemberCopyError::Unavailable
            })?;
        loop {
            let decision = self
                .budget
                .check_and_consume(BUDGET_KEY, quota)
                .await
                .map_err(|error| {
                    tracing::warn!(%error, "the call budget of the member copy is unavailable");
                    MemberCopyError::Unavailable
                })?;
            if decision.allowed {
                return Ok(());
            }
            let retry_after = decision.retry_after.max(SHORTEST_WAIT);
            patience = patience
                .checked_sub(retry_after)
                .ok_or(MemberCopyError::BudgetSpent { retry_after })?;
            sleep(retry_after).await;
        }
    }
}
