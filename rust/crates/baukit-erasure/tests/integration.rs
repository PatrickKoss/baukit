#![cfg(test)]

#[path = "support/logs.rs"]
mod logs;
#[path = "support/postgres_database.rs"]
mod postgres_database;
#[path = "support/postgres_fixture.rs"]
mod postgres_fixture;
#[path = "support/profiles_product.rs"]
mod profiles_product;

mod adapter_vs_fake;
#[cfg(feature = "api-providers")]
mod api_providers;
mod audit;
mod cancelled_job;
mod cassette_erasure;
mod configuration;
mod credential_refresh;
mod deferred_past_cap;
mod fenced_writes;
mod foreign_key;
mod further_subjects;
mod key_rotation;
#[cfg(feature = "keycloak")]
mod keycloak;
#[cfg(feature = "keycloak")]
mod keycloak_http;
mod lent_transaction;
mod metrics_registration;
mod operator_requeue;
mod postgres;
mod postgres_inline_timeout;
mod postgres_protocol_events;
#[cfg(feature = "activity")]
mod security_feed;
mod worker_log;
mod write_scopes;
