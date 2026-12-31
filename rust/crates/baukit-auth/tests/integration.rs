#![cfg(test)]

#[path = "support/migrations.rs"]
mod merged;

#[path = "support/pending_notes.rs"]
mod pending_notes;

mod adapter_vs_fake;
mod api_token_activity;
mod api_token_store_errors;
mod browser_session;
mod callers;
mod capture_erasure;
mod chosen_objects;
mod client_auth;
mod client_grants;
mod client_grants_vs_fake;
mod credential_recheck;
mod credential_spend;
mod credential_usage;
mod grant_check;
#[cfg(feature = "trace-validation")]
mod grant_revoke_trace;
mod keycloak_client_auth;
mod narrowed_writes;
#[cfg(feature = "trace-validation")]
mod pending_action_trace;
mod pending_actions;
mod pending_actions_vs_fake;
mod postgres;
mod providers;
mod selected_routes;
mod store_audit;
mod token_profiles;
