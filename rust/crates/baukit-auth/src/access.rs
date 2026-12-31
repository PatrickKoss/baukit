//! Which routes a caller may use.
//!
//! A [`Permission`] is `<resource>:<action>`, for example `notes:read`. No permission includes
//! another: `notes:write` does not allow `notes:read`.
//!
//! A [`Caller`] may do what the user may do **and** the grant allows **and** the token carries. The
//! user's own session has no grant, so it keeps the full rights of the user. Every other caller
//! counts as an agent, also one that no verifier recognized.
//!
//! The product lists each route once with its [`Access`]. [`AccessTable::new`] fails when an
//! operation of the OpenAPI document has no rule, so the service does not start. [`enforce_access`]
//! answers 403 on a route without a rule, also for a session.
//!
//! The table knows nothing about rows. Queries still name the owner.
//!
//! ```
//! use axum::{Router, middleware, routing::get};
//! use baukit_auth::access::{
//!     Access, AccessTable, AccessTableError, Permission, Route, enforce_access,
//! };
//! use baukit_auth::{AuthState, IdentityVerifier, establish_principal};
//! use axum::http::Method;
//! use utoipa::openapi::OpenApi;
//!
//! const NOTES_READ: Permission = Permission::new("notes:read");
//! const NOTES_DELETE: Permission = Permission::new("notes:delete");
//!
//! const ROUTES: &[Route] = &[
//!     (Method::GET, "/v1/notes", Access::Granted(&[NOTES_READ])),
//!     (Method::DELETE, "/v1/notes/{id}", Access::Granted(&[NOTES_DELETE])),
//!     (Method::GET, "/v1/me/export", Access::SessionOnly),
//!     (Method::GET, "/healthz", Access::Public),
//! ];
//!
//! fn protect<V: IdentityVerifier>(
//!     routes: Router,
//!     document: &OpenApi,
//!     auth: AuthState<V>,
//! ) -> Result<Router, AccessTableError> {
//!     let table = AccessTable::new(ROUTES, document)?;
//!     Ok(routes
//!         .route_layer(middleware::from_fn_with_state(table, enforce_access))
//!         .layer(middleware::from_fn_with_state(auth, establish_principal)))
//! }
//! ```

mod caller;
mod document;
mod middleware;
mod needed;
mod permission;
mod selection;
mod table;
#[cfg(feature = "sqlx-postgres")]
mod touches;

pub use caller::Caller;
pub use document::{document_access, permissions_schema};
pub use middleware::enforce_access;
pub use needed::NeededPermissions;
pub use permission::{Action, MAX_PERMISSION_LENGTH, Permission};
pub use selection::{ChosenObjects, ChosenObjectsError, MAX_CHOSEN_OBJECTS, Selection};
pub use table::{Access, AccessTable, AccessTableError, Route};
#[cfg(feature = "sqlx-postgres")]
pub use touches::Touches;

pub(crate) use permission::action_of;
#[cfg(feature = "sqlx-postgres")]
pub(crate) use touches::NotChosen;
