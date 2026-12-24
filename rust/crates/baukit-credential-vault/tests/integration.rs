#![cfg(test)]

#[cfg(feature = "managed-keys")]
#[path = "support/postgres.rs"]
mod postgres;
#[cfg(feature = "managed-keys")]
#[path = "support/rows.rs"]
mod rows;
#[cfg(feature = "managed-keys")]
mod support;

#[cfg(feature = "test-support")]
mod adapter_vs_fake;
#[cfg(feature = "test-support")]
mod managed_keys;
#[cfg(feature = "managed-keys")]
mod managed_keys_postgres;
mod properties;
mod readme_examples;
#[cfg(feature = "managed-keys")]
mod vault_postgres;
#[cfg(feature = "test-support")]
mod versioned_vault;
