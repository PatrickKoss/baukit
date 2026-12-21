#![cfg(test)]

#[cfg(feature = "server")]
#[path = "support/server_fixture.rs"]
mod fixture;
#[path = "consent/memory.rs"]
mod memory;

mod adapter_vs_fake;
mod consent_domain;
mod consent_postgres;
mod consent_routes;
#[cfg(feature = "server")]
mod metrics_registration;
mod portable_export;
mod receipts;
#[cfg(feature = "server")]
mod server;
mod validation;
mod wire;
