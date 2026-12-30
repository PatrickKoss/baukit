#![cfg(test)]

#[cfg(feature = "server")]
#[path = "support/server_fixture.rs"]
mod fixture;
#[cfg(feature = "consent")]
#[path = "consent/memory.rs"]
mod memory;

#[cfg(feature = "activity")]
mod activity;
#[cfg(feature = "consent")]
mod adapter_vs_fake;
#[cfg(feature = "consent")]
mod consent_domain;
#[cfg(feature = "consent")]
mod consent_erasure;
mod consent_postgres;
#[cfg(feature = "consent")]
mod consent_routes;
#[cfg(feature = "server")]
mod metrics_registration;
mod portable_export;
mod receipts;
#[cfg(feature = "server")]
mod server;
mod validation;
mod wire;
