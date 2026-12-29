#![cfg(test)]

#[path = "support/migrations.rs"]
mod merged;

mod adapter_vs_fake;
mod api_token_activity;
mod api_token_store_errors;
mod browser_session;
mod callers;
mod capture_erasure;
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
mod postgres;
mod providers;
mod store_audit;
mod token_profiles;
