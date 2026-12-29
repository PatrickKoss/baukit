//! Who may use which route. Every route of the public API needs a rule here.

use axum::http::Method;
use baukit_auth::access::{
    Access::{self, AsksFirst, Granted, Public, SessionOnly},
    AccessTable, AccessTableError, Route,
};

pub use {{ context.app_crate }}_ports::permissions::ITEMS_DELETE;
pub use {{ context.app_crate }}_ports::permissions::ITEMS_READ;
pub use {{ context.app_crate }}_ports::permissions::ITEMS_WRITE;

use crate::openapi_document;

const READ: Access = Granted(&[ITEMS_READ]);
const WRITE: Access = Granted(&[ITEMS_WRITE]);
const READ_CHOSEN: Access = Granted(&[ITEMS_READ]).selects();
const WRITE_CHOSEN: Access = Granted(&[ITEMS_WRITE]).selects();
const DELETE_CHOSEN: Access = AsksFirst(&[ITEMS_DELETE]).selects();

/// The rule of each route. A route without one answers 403 to everyone, and [`access_table`] fails
/// when the OpenAPI document has an operation without one.
///
/// `READ` and `WRITE` are closed to a credential that the user limited to chosen items: a new item is not
/// one of them, and a pull also names deleted items. The rules that end in `_CHOSEN` open a route to it with
/// [`selects`](Access::selects), so use them only where the handler filters by the caller's selection.
///
/// `Public` also marks the routes that check their caller themselves:
///
/// - `/auth/session/*` checks the origin, and `refresh` and `logout` also the session cookie.
{% if context.mcp %}/// - `/mcp` checks an access token of its own audience, and answers 405 to GET and DELETE.
{% endif %}{% if context.platform %}/// - `/platform/inbound` checks the signature of the hub.
{% endif %}pub const ROUTES: &[Route] = &[
    (Method::GET, "/items", READ_CHOSEN),
    (Method::POST, "/items", WRITE),
    (Method::GET, "/items/{id}", READ_CHOSEN),
    (Method::PUT, "/items/{id}", WRITE_CHOSEN),
    (Method::DELETE, "/items/{id}", DELETE_CHOSEN),
    (Method::GET, "/sync/items", READ),
    (Method::GET, "/me", SessionOnly),
    (Method::DELETE, "/me", SessionOnly),
    (Method::GET, "/me/export", SessionOnly),
    (Method::GET, "/me/activity", SessionOnly),
    (Method::GET, "/me/consents", SessionOnly),
    (Method::GET, "/me/consents/history", SessionOnly),
    (Method::PUT, "/me/consents/{purpose}", SessionOnly),
    (Method::GET, "/me/erasures/{operationId}", SessionOnly),
    (Method::GET, "/permissions", SessionOnly),
    (Method::GET, "/selectable/{type}", SessionOnly),
    (Method::GET, "/api-tokens", SessionOnly),
    (Method::POST, "/api-tokens", SessionOnly),
    (Method::DELETE, "/api-tokens/{id}", SessionOnly),
    (Method::GET, "/agent-grants", SessionOnly),
    (Method::PATCH, "/agent-grants/{id}", SessionOnly),
    (Method::DELETE, "/agent-grants/{id}", SessionOnly),
    (Method::POST, "/agent-grants/{id}/reconnect", SessionOnly),
    (Method::GET, "/pending-actions", SessionOnly),
    (Method::POST, "/pending-actions/{id}/approve", SessionOnly),
    (Method::POST, "/pending-actions/{id}/reject", SessionOnly),
{% if context.platform %}    (
        Method::GET,
        "/organizations/{organizationId}/membership",
        SessionOnly,
    ),
    (Method::POST, "/platform/inbound", Public),
{% endif %}    (Method::GET, "/.well-known/security.txt", Public),
    (Method::POST, "/telemetry/v1/logs", Public),
    (Method::POST, "/auth/session/return", Public),
    (Method::POST, "/auth/session/exchange", Public),
    (Method::POST, "/auth/session/refresh", Public),
    (Method::POST, "/auth/session/logout", Public),
{% if context.mcp %}    (Method::POST, "/mcp", Public),
    (Method::GET, "/mcp", Public),
    (Method::DELETE, "/mcp", Public),
    (Method::GET, "/.well-known/oauth-protected-resource", Public),
    (
        Method::GET,
        "/.well-known/oauth-protected-resource/mcp",
        Public,
    ),
{% endif %}];

/// Checks the rules against the OpenAPI document.
///
/// # Errors
///
/// Returns [`AccessTableError`] when an operation has no rule or a rule cannot hold.
pub fn access_table() -> Result<AccessTable, AccessTableError> {
    AccessTable::new(ROUTES, &openapi_document())
}
