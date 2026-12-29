//! The [`ArchiveStore`](baukit_audit::ArchiveStore) of `baukit-audit` on S3 object storage.
//!
//! [`S3ArchiveStore`] signs its requests with the `object_store` crate and sends each of them through a
//! [`GuardedClient`](baukit_egress::GuardedClient). `object_store` is built without an HTTP client of
//! its own.

#![deny(missing_docs)]

mod config;
mod connector;
mod fault;
mod store;

pub use config::{S3ArchiveConfig, S3Credentials};
pub use fault::S3Fault;
pub use store::{ARCHIVE_DESTINATION, S3ArchiveStore, S3ArchiveStoreError};

// Compiles the README's examples so they cannot drift from the API.
#[doc = include_str!("../README.md")]
#[cfg(doctest)]
struct ReadmeDoctests;
