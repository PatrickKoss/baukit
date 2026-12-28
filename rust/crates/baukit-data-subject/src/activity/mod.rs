//! `GET /me/activity`: a signed-in user reads the activity feed of the own account.
//!
//! [`ActivityService`] reads a page of an [`ActivityLog`](baukit_audit::ActivityLog) and asks
//! [`ActivityLabels`] for the names of the tokens, agents and targets on it. The feed stores only
//! ids, so a renamed token shows its new name and a deleted one shows none.

mod http;
mod labels;
mod postgres;
mod service;

pub use http::{ActivityOpenApi, activity_routes};
pub use labels::{ActivityLabels, LabelSet, WantedLabels};
pub use postgres::PostgresCredentialLabels;
pub use service::ActivityService;
