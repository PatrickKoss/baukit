#![cfg(test)]

#[cfg(feature = "server")]
#[path = "support/server_fixture.rs"]
mod fixture;
#[path = "consent/memory.rs"]
mod memory;

mod consent_domain;
mod consent_postgres;
mod consent_routes;
#[cfg(feature = "server")]
mod metrics_registration;
#[cfg(feature = "server")]
mod server;
mod validation;
