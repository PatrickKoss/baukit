#![cfg(test)]

#[path = "support/migrations.rs"]
mod merged;

mod adapter_vs_fake;
mod api_token_activity;
mod browser_session;
mod callers;
mod capture_erasure;
mod client_auth;
mod keycloak_client_auth;
mod postgres;
mod providers;
mod token_profiles;
