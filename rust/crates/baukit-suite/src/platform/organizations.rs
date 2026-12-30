use super::{HubClient, HubError};
use baukit_resilience::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OrganizationStatus {
    Active,
    Suspended,
}

/// The calling product's view of a business organization.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationSummary {
    pub organization_id: Uuid,
    /// The display name. `None` from an older hub that omits it.
    #[serde(default)]
    pub name: Option<String>,
    pub status: OrganizationStatus,
    pub product_id: String,
    pub tier: String,
    pub features: Vec<String>,
    /// `None` for a per-organization plan without a seat limit.
    #[serde(default)]
    pub paid_quantity: Option<u64>,
    pub assigned_seats: u64,
    /// Matches the latest `organization.updated` event, or 0 before the first.
    pub revision: u64,
    /// The organization has an active WorkOS SSO connection.
    pub sso_connection_active: bool,
    /// The organization has an active WorkOS directory sync.
    pub directory_sync_active: bool,
}

/// A member's role in the organization, independent of the product.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrganizationRole {
    Owner,
    Admin,
    Billing,
    Member,
}

/// A member who can use the calling product: a seat holder for a business
/// product, or any active member for a membership product.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationMember {
    pub suite_subject: String,
    pub account_role: OrganizationRole,
}

/// One page of members who can use the calling product, sorted by the hub's
/// account order.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationMemberPage {
    pub items: Vec<OrganizationMember>,
    /// Pass to the next `members` call. `None` on the last page.
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// An organization in which a subject can use the calling product.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubjectOrganization {
    pub organization_id: Uuid,
    pub account_role: OrganizationRole,
}

/// One page of a subject's organizations, sorted by organization ID.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubjectOrganizationPage {
    pub items: Vec<SubjectOrganization>,
    /// Pass to the next `organizations_for_subject` call. `None` on the last page.
    #[serde(default)]
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum OrganizationError {
    /// `platform_organization_not_found`: unknown, or invisible to this product.
    #[error("platform_organization_not_found")]
    NotFound,
    #[error("organization_unavailable")]
    Unavailable,
    #[error(transparent)]
    Hub(HubError),
}
impl From<HubError> for OrganizationError {
    fn from(error: HubError) -> Self {
        match error {
            HubError::Rejected { status: 404, code }
                if code.as_deref() == Some("platform_organization_not_found") =>
            {
                Self::NotFound
            }
            HubError::Unavailable | HubError::CoolingDown { .. } => Self::Unavailable,
            other => Self::Hub(other),
        }
    }
}

pub trait OrganizationDirectory: Send + Sync + 'static {
    fn summary(
        &self,
        organization_id: Uuid,
    ) -> impl Future<Output = Result<OrganizationSummary, OrganizationError>> + Send;
}

/// Reads `GET /platform/v1/organizations/{id}`. Requires `organizations:read`.
pub struct HubOrganizations<K = SystemClock> {
    hub: Arc<HubClient<K>>,
}
impl<K> Clone for HubOrganizations<K> {
    fn clone(&self) -> Self {
        Self {
            hub: Arc::clone(&self.hub),
        }
    }
}
impl<K: Clock + 'static> HubOrganizations<K> {
    pub fn new(hub: Arc<HubClient<K>>) -> Self {
        Self { hub }
    }
    fn paged_query<'a>(&'a self, cursor: Option<&'a str>) -> Vec<(&'a str, &'a str)> {
        let mut query = vec![("product", self.hub.product_id())];
        query.extend(cursor.map(|cursor| ("cursor", cursor)));
        query
    }
    /// Reads `GET /platform/v1/organizations/{id}/members?product=<caller>&cursor=`.
    /// Start with `None` and pass each `next_cursor` until it is `None`. A
    /// malformed or foreign cursor is `HubError::Rejected` with `invalid_pagination`.
    ///
    /// # Errors
    ///
    /// `OrganizationError::NotFound` for a 404 `platform_organization_not_found`, `Unavailable`
    /// for `HubError::Unavailable`, and `Hub` with any other [`HubClient::get_json`] error,
    /// including `Rejected` for a bad cursor.
    pub async fn members(
        &self,
        organization_id: Uuid,
        cursor: Option<&str>,
    ) -> Result<OrganizationMemberPage, OrganizationError> {
        Ok(self.member_page(organization_id, cursor).await?)
    }
    async fn member_page(
        &self,
        organization_id: Uuid,
        cursor: Option<&str>,
    ) -> Result<OrganizationMemberPage, HubError> {
        let id = organization_id.to_string();
        let query = self.paged_query(cursor);
        self.hub
            .get_json_with_query(&["organizations", &id, "members"], &query)
            .await
    }
    /// Reads `GET /platform/v1/accounts/{suiteSubject}/organizations?product=<caller>&cursor=`.
    /// An unknown subject gets an empty page. Paging works like `members`.
    ///
    /// # Errors
    ///
    /// `OrganizationError::Unavailable` for `HubError::Unavailable`, `NotFound` for a 404
    /// `platform_organization_not_found`, and `Hub` with any other [`HubClient::get_json`] error.
    pub async fn organizations_for_subject(
        &self,
        suite_subject: &str,
        cursor: Option<&str>,
    ) -> Result<SubjectOrganizationPage, OrganizationError> {
        Ok(self.subject_page(suite_subject, cursor).await?)
    }
    async fn subject_page(
        &self,
        suite_subject: &str,
        cursor: Option<&str>,
    ) -> Result<SubjectOrganizationPage, HubError> {
        let query = self.paged_query(cursor);
        self.hub
            .get_json_with_query(&["accounts", suite_subject, "organizations"], &query)
            .await
    }
    /// [`Self::organizations_for_subject`] plus the hub's trace clock from the
    /// answer's `tracestate`, which only a trace build reads.
    ///
    /// # Errors
    ///
    /// As [`Self::organizations_for_subject`].
    pub(crate) async fn organizations_for_subject_traced(
        &self,
        suite_subject: &str,
        cursor: Option<&str>,
    ) -> Result<(SubjectOrganizationPage, Option<u64>), OrganizationError> {
        let query = self.paged_query(cursor);
        Ok(self
            .hub
            .get_json_traced(&["accounts", suite_subject, "organizations"], &query)
            .await?)
    }
}
impl<K: Clock + 'static> OrganizationDirectory for HubOrganizations<K> {
    async fn summary(
        &self,
        organization_id: Uuid,
    ) -> Result<OrganizationSummary, OrganizationError> {
        let id = organization_id.to_string();
        let summary: OrganizationSummary = self.hub.get_json(&["organizations", &id]).await?;
        if summary.organization_id != organization_id || summary.product_id != self.hub.product_id()
        {
            return Err(OrganizationError::Hub(HubError::InvalidResponse));
        }
        Ok(summary)
    }
}
#[cfg(feature = "member-copy")]
impl<K: Clock + 'static> super::member_copy::MemberDirectory for HubOrganizations<K> {
    async fn members(
        &self,
        organization: Uuid,
        cursor: Option<&str>,
    ) -> Result<OrganizationMemberPage, HubError> {
        self.member_page(organization, cursor).await
    }
    async fn organizations_for_subject(
        &self,
        subject: &str,
        cursor: Option<&str>,
    ) -> Result<SubjectOrganizationPage, HubError> {
        self.subject_page(subject, cursor).await
    }
}
