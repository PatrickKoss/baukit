{% if context.platform %}use std::error::Error;

{% endif %}use baukit_test::{
    Access::{self, Allowed, NotFound, Unauthenticated},
    Caller, PermissionTable,
};
{% if context.platform %}
use {{ context.app_crate }}_bin::ProductConfig;

use super::organization_hub::{Hub, settings};
{% endif %}
{% if context.platform %}/// Anonymous, a member of the organization, and the owner of the item and the organization.
const CALLERS: usize = 3;

const SIGNED_IN: [Access; CALLERS] = [Unauthenticated, Allowed, Allowed];
const OWNER_ONLY: [Access; CALLERS] = [Unauthenticated, NotFound, Allowed];
const UNKNOWN_ID: [Access; CALLERS] = [Unauthenticated, NotFound, NotFound];
/// Only the hub's signature opens the route, and no user holds it.
const HUB_ONLY: [Access; CALLERS] = [Unauthenticated; CALLERS];
{% else %}/// Anonymous and the owner of the item.
const CALLERS: usize = 2;

const SIGNED_IN: [Access; CALLERS] = [Unauthenticated, Allowed];
const OWNER_ONLY: [Access; CALLERS] = [Unauthenticated, Allowed];
const UNKNOWN_ID: [Access; CALLERS] = [Unauthenticated, NotFound];
{% endif %}
/// What every caller gets from every documented operation.
///
/// The rows run from top to bottom: the ones that delete the item and the account come last.
pub fn table(callers: [Caller; CALLERS]) -> PermissionTable<CALLERS> {
    PermissionTable::new(callers)
{% if context.platform %}        .route(
            "get",
            "/organizations/{organizationId}/membership",
            SIGNED_IN,
        )
        .route("post", "/platform/inbound", HUB_ONLY)
{% endif %}        .route("get", "/me", SIGNED_IN)
        .route("get", "/me/export", SIGNED_IN)
        .route("get", "/me/consents", SIGNED_IN)
        .route("get", "/me/consents/history", SIGNED_IN)
        .route("put", "/me/consents/{purpose}", SIGNED_IN)
        .route("get", "/me/erasures/{operationId}", UNKNOWN_ID)
        .route("get", "/items", SIGNED_IN)
        .route("post", "/items", SIGNED_IN)
        .route("get", "/sync/items", SIGNED_IN)
        .route("get", "/items/{id}", OWNER_ONLY)
        .route("put", "/items/{id}", OWNER_ONLY)
        .route("delete", "/items/{id}", OWNER_ONLY)
        .route("get", "/permissions", SIGNED_IN)
        .route("get", "/selectable/{type}", UNKNOWN_ID)
        .route("get", "/api-tokens", SIGNED_IN)
        .route("post", "/api-tokens", SIGNED_IN)
        .route("delete", "/api-tokens/{id}", UNKNOWN_ID)
        .route("get", "/agent-grants", SIGNED_IN)
        .route("patch", "/agent-grants/{id}", UNKNOWN_ID)
        .route("delete", "/agent-grants/{id}", UNKNOWN_ID)
        .route("post", "/agent-grants/{id}/reconnect", UNKNOWN_ID)
        .route("get", "/pending-actions", SIGNED_IN)
        .route("post", "/pending-actions/{id}/approve", UNKNOWN_ID)
        .route("post", "/pending-actions/{id}/reject", UNKNOWN_ID)
        .route("get", "/me/activity", SIGNED_IN)
        .route("delete", "/me", SIGNED_IN)
}
{% if context.platform %}
/// Settings of a product whose hub lists `member` and `owner` in the fixture organization.
pub async fn hub_config(member: &str, owner: &str) -> Result<ProductConfig, Box<dyn Error>> {
    let hub = Hub::default();
    hub.set(&format!("suite|{member}"), Some("member"))?;
    hub.set(&format!("suite|{owner}"), Some("owner"))?;
    Ok(settings(&hub.serve().await?))
}
{% endif -%}
