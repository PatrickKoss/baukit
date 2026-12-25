use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::State,
    response::{IntoResponse as _, Response},
    routing::get,
};
use baukit_auth::{AuthRejection, Principal};
use baukit_http::{ApiError, ApiPath, ErrorEnvelope};
use baukit_suite::{
    domain::suite_subject,
    platform::{
        AccountPlan, EntitlementSourceError, HubAccountPlan, HubClient, HubClientConfig,
        HubOrganizations, OrganizationRole, PlanError, PlatformConfig, PlatformCredits,
        PostgresEntitlementCache, TicketSource, VerifiedTicketSource, require_role,
    },
};
use serde::Serialize;
use serde_json::{Map, Value};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{HubTicketSource, PlatformHubConfig};

const SUBJECT_CLAIM: &str = "sub";

impl TicketSource for HubTicketSource {
    async fn ticket(&self, suite_subject: &str) -> Result<String, EntitlementSourceError> {
        self.fetch_ticket(suite_subject, &self.product_id).await
    }
}

/// The hub-mode account plan behind the organization routes. Each API replica
/// caches memberships for `ORGANIZATION_CACHE_TTL_SECONDS`, and
/// `MembershipEvictionHandler` evicts an entry when the hub reports a change.
pub type OrganizationPlan = HubAccountPlan<
    PostgresEntitlementCache,
    VerifiedTicketSource<HubTicketSource>,
    PlatformCredits,
    HubOrganizations,
>;

/// Builds the organization plan in hub mode when `platform_hub.api_url` is set.
/// The hub plans page is `<hub_issuer>/plans`.
///
/// # Errors
///
/// Returns an error when the platform or hub settings are invalid.
pub fn organization_plan(
    platform: &PlatformConfig,
    hub: &PlatformHubConfig,
    cache: Arc<PostgresEntitlementCache>,
) -> Result<Option<OrganizationPlan>, Box<dyn std::error::Error>> {
    hub.validate_for(platform)?;
    let (Some(issuer), Some(api_url)) = (platform.hub_issuer.as_deref(), hub.api_url.clone())
    else {
        return Ok(None);
    };
    let client = hub.hub_client(platform)?;
    let config = HubClientConfig {
        api_url,
        token: hub.service_token.clone(),
        ..HubClientConfig::default()
    };
    let hub_client = Arc::new(HubClient::new(
        &config,
        &platform.product_id,
        client.clone(),
    )?);
    let verifier = platform
        .ticket_verifier(client)?
        .ok_or("hub mode is required")?;
    let tickets =
        VerifiedTicketSource::new(Arc::new(HubTicketSource::new(platform, hub)?), verifier);
    let credits = Arc::new(platform.credits(Some(Arc::clone(&hub_client)))?);
    let plans_url = format!("{}/plans", issuer.trim_end_matches('/'));
    let plan = HubAccountPlan::new(
        platform.product_id.clone(),
        tickets,
        cache,
        credits,
        &plans_url,
    )?
    .with_organizations(Arc::new(HubOrganizations::new(hub_client)));
    Ok(Some(plan))
}

/// The caller's role in an organization.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationMembershipDto {
    pub organization_id: Uuid,
    pub role: OrganizationRole,
}

/// Answers organization reads. `plan` is `None` when no hub lists organizations.
pub struct OrganizationApi<P> {
    plan: Option<Arc<P>>,
    identity_domain: Option<String>,
}

impl<P: AccountPlan> OrganizationApi<P> {
    pub fn new(plan: Option<Arc<P>>, identity_domain: Option<String>) -> Self {
        Self {
            plan,
            identity_domain,
        }
    }

    /// The caller's role, when it is at least member.
    async fn role(
        &self,
        organization_id: Uuid,
        principal: &Principal,
    ) -> Result<OrganizationRole, PlanError> {
        let Some(plan) = &self.plan else {
            return Err(PlanError::OrganizationNotAccessible);
        };
        let claims = Map::from_iter([(SUBJECT_CLAIM.to_owned(), Value::from(principal.subject()))]);
        let subject = suite_subject(
            self.identity_domain.as_deref(),
            Some(SUBJECT_CLAIM),
            &claims,
        )
        .map_err(|_| PlanError::SuiteIdentityMissing)?;
        require_role(
            plan.as_ref(),
            organization_id,
            subject,
            OrganizationRole::Member,
        )
        .await
    }
}

/// `GET /organizations/{organizationId}/membership`. Mount it behind the
/// layer that establishes the `Principal`.
pub fn organization_membership_router<P: AccountPlan>(api: OrganizationApi<P>) -> Router {
    Router::new()
        .route(
            "/organizations/{organizationId}/membership",
            get(organization_membership::<P>),
        )
        .with_state(Arc::new(api))
}

#[utoipa::path(
    get,
    path = "/organizations/{organizationId}/membership",
    operation_id = "getOrganizationMembership",
    description = "Returns the caller's role when the hub lists them as a member of the organization with at least the member role. The answer comes from this replica's membership cache, which a hub membership event evicts.",
    security(("bearerAuth" = [])),
    params(("organizationId" = Uuid, Path, description = "The hub organization")),
    responses(
        (status = 200, description = "The caller's role", body = OrganizationMembershipDto),
        (status = 401, description = "Authentication required", body = ErrorEnvelope),
        (status = 403, description = "organization_not_accessible: not a member, or a role below member", body = ErrorEnvelope),
        (status = 503, description = "entitlements_unavailable: retry after `Retry-After`", body = ErrorEnvelope)
    ),
    tag = "organizations"
)]
async fn organization_membership<P: AccountPlan>(
    State(api): State<Arc<OrganizationApi<P>>>,
    ApiPath(organization_id): ApiPath<Uuid>,
    principal: Option<Extension<Principal>>,
) -> Result<Json<OrganizationMembershipDto>, Response> {
    let Some(Extension(principal)) = principal else {
        return Err(AuthRejection::Unauthenticated.into_response());
    };
    let role = api
        .role(organization_id, &principal)
        .await
        .map_err(|error| ApiError::from(error).into_response())?;
    Ok(Json(OrganizationMembershipDto {
        organization_id,
        role,
    }))
}

#[derive(utoipa::OpenApi)]
#[openapi(
    paths(organization_membership),
    components(schemas(OrganizationMembershipDto, OrganizationRole))
)]
pub struct OrganizationMembershipOpenApi;
