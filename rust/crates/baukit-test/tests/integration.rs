#![cfg(test)]

mod access_table;
#[cfg(feature = "sqlx-postgres")]
mod clock_skew_postgres;
mod concurrent_start;
mod container_cleanup;
#[cfg(feature = "data-subject")]
mod data_subject_conformance;
#[cfg(feature = "data-subject")]
mod data_subject_target;
#[cfg(feature = "sqlx-postgres")]
mod dependency_readiness;
#[cfg(feature = "sqlx-postgres")]
mod faults;
mod identity_erasure_routes;
#[cfg(feature = "sqlx-postgres")]
mod lease_conformance;
#[cfg(feature = "sqlx-postgres")]
mod lease_stores;
mod oidc_clients;
mod oidc_grants;
mod oidc_token_validation;
mod openapi_request;
mod openapi_response;
mod permission_table;
mod principal_claims;
mod provider_auth_adapters;
mod replay;
mod security_helpers;
mod stable_ports;
mod tls_provider;
mod verified_client_identity;
