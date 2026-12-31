use std::{error::Error, num::NonZeroU32, sync::Arc};

use baukit_auth::{
    ApiTokenFormat, ApiTokenPolicyRejection, ApiTokenService, ApiTokenStore, PostgresApiTokenStore,
    access::Permission,
    chosen_objects::SelectableObjects,
    client_grant::{ClientGrantService, ClientGrantStore, ManageUrl, PostgresClientGrantStore},
    pending_action::PostgresPendingActionStore,
};
use baukit_config::{BaukitConfig, Environment};
{% if not (context.web or context.pwa) %}use baukit_telemetry::tracing;
{% endif %}
use {{ context.app_crate }}_api::{CredentialApi, PendingActionApi};
use {{ context.app_crate }}_postgres::FeedClientGrants;
use {{ context.app_crate }}_postgres::PostgresItemRepository;
use {{ context.app_crate }}_postgres::PostgresUserRepository;
use {{ context.app_crate }}_postgres::ProductActionRunner;
use {{ context.app_crate }}_postgres::SelectableItems;

use crate::{ProductAuditEvents, ProductConfig, audit_events, permissions::permissions};

/// Every API token starts with it, so a secret scanner and the verifier know one.
const TOKEN_MARKER: &str = "{{ context.app_crate | replace("_", "") }}_";
const MAX_ACTIVE_TOKENS: u32 = 20;
/// The code of the answer to a token beyond [`MAX_ACTIVE_TOKENS`].
const TOKEN_LIMIT_REACHED: &str = "api_token_limit_reached";

/// Tokens in PostgreSQL. Each change commits together with its audit entry.
pub type ProductApiTokenStore = PostgresApiTokenStore<ProductAuditEvents, PostgresUserRepository>;
/// Client grants in PostgreSQL. Each change commits together with its audit entry.
pub type ProductClientGrantStore =
    FeedClientGrants<PostgresClientGrantStore<ProductAuditEvents, PostgresUserRepository>>;
/// What a credential can be limited to. Add the objects of another type to its adapter.
pub type ProductSelectableObjects = SelectableItems;
/// The credentials of the binary.
pub type ProductCredentials =
    CredentialApi<ProductApiTokenStore, ProductClientGrantStore, ProductSelectableObjects>;
/// The questions of agents in PostgreSQL. An approval runs the action in its own transaction.
pub type ProductPendingActionStore = PostgresPendingActionStore<ProductActionRunner>;

/// The pending actions that the binary serves. An approved write goes through `items`.
#[must_use]
pub fn product_pending_actions(
    items: PostgresItemRepository,
    manage_url: ManageUrl,
) -> PendingActionApi<ProductPendingActionStore> {
    let pool = items.pool().clone();
    PendingActionApi {
        store: Arc::new(PostgresPendingActionStore::new(
            pool,
            ProductActionRunner::new(items),
        )),
        manage_url,
    }
}

/// The credentials that the binary serves.
///
/// # Errors
///
/// The errors of [`credential_api`] and of the audit log.
pub fn product_credentials(
    pool: &sqlx::PgPool,
    users: &PostgresUserRepository,
) -> Result<ProductCredentials, Box<dyn Error>> {
    let (tokens, grants) = product_credential_stores(pool, users)?;
    credential_api(tokens, grants, SelectableItems::new(pool.clone()))
}

/// The stores of [`product_credentials`].
///
/// # Errors
///
/// The errors of the audit log.
pub fn product_credential_stores(
    pool: &sqlx::PgPool,
    users: &PostgresUserRepository,
) -> Result<(ProductApiTokenStore, ProductClientGrantStore), Box<dyn Error>> {
    let limit = ApiTokenPolicyRejection::new(TOKEN_LIMIT_REACHED)?
        .with_detail("limit", MAX_ACTIVE_TOKENS)?;
    let audit = audit_events(pool.clone())?;
    let tokens = PostgresApiTokenStore::new(pool.clone())
        .with_active_token_limit(NonZeroU32::try_from(MAX_ACTIVE_TOKENS)?, limit)
        .with_audit_events(audit.clone())
        .with_audit_account(users.clone());
    let grants = PostgresClientGrantStore::new(pool.clone())
        .with_audit_events(audit)
        .with_audit_account(users.clone());
    Ok((tokens, FeedClientGrants::new(grants, users.clone())))
}

/// API tokens and client grants over any stores. A new OAuth client starts with the permissions that
/// are on by default. `ASK_FIRST_DEFAULTS` of baukit-auth decides whether the user approves each use
/// of an askable permission until they choose otherwise.
///
/// # Errors
///
/// Returns an error when the access rules cannot hold or a permission that is on by default does
/// more than read.
pub fn credential_api<T: ApiTokenStore, G: ClientGrantStore, O: SelectableObjects>(
    tokens: T,
    grants: G,
    objects: O,
) -> Result<CredentialApi<T, G, O>, Box<dyn Error>> {
    let permissions = permissions()?;
    let defaults: Vec<Permission> = permissions
        .iter()
        .copied()
        .filter(|permission| permission.is_on_by_default())
        .collect();
    let format = ApiTokenFormat::new(TOKEN_MARKER)?;
    Ok(CredentialApi {
        tokens: ApiTokenService::with_format(Arc::new(tokens), format)
            .with_ask_first(&permissions)
            .with_chosen_objects(&permissions),
        grants: ClientGrantService::new(Arc::new(grants), &defaults)?
            .with_ask_first(&permissions)
            .with_chosen_objects(&permissions),
        objects: Arc::new(objects),
        permissions: permissions.into(),
    })
}

/// The page on which a person changes what an OAuth client may do: `auth.manage_url`, or the local
/// {{ "web app" if context.web or context.pwa else "API" }} in the local environment.
///
/// # Errors
///
/// Returns an error for an address that is no absolute HTTP(S) URL and for a missing one outside the
/// local environment.
pub fn manage_url(config: &BaukitConfig<ProductConfig>) -> Result<ManageUrl, Box<dyn Error>> {
    if let Some(address) = &config.product.auth.manage_url {
        return ManageUrl::new(address).map_err(|error| format!("auth.manage_url: {error}").into());
    }
    if config.environment != Environment::Local {
        return Err("auth.manage_url is required outside the local environment".into());
    }
{% if context.web or context.pwa %}    Ok(ManageUrl::new(
        "http://localhost:{{ context.web_origin_ports[0] }}/settings/permissions",
    )?)
{% else %}    tracing::warn!(
        message =
            "auth.manage_url is not set, so a refused OAuth client names an address without a page"
    );
    let port = config.http.port;
    Ok(ManageUrl::new(&format!(
        "http://localhost:{port}/settings/permissions"
    ))?)
{% endif %}}
