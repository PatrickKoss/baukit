#![cfg(test)]

mod activity;
mod adapter_vs_fake;
mod archive;
mod archive_rights;
mod archive_schema;
mod chains;
mod confidential_read;
mod consent_event;
mod maintenance_clock;
mod maintenance_job;
#[path = "support/migrations.rs"]
mod migrations;
mod postgres;
mod retention_classes;
mod vectors;
mod verification;
mod versions;
mod via;
