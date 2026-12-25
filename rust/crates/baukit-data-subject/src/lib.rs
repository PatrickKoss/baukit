//! Data subject v1 wire types, identifier normalization, and Ed25519 DSSE receipts.
//!
//! The core is available with `default-features = false`. The default `server`
//! feature adds HTTP routes, a PostgreSQL store, and durable erasure and export execution.
#![deny(missing_docs)]

#[cfg(feature = "activity")]
pub mod activity;
pub mod codes;
pub mod consent;
#[cfg(any(feature = "consent", feature = "server"))]
mod lent;
mod portable;
mod receipt;
#[cfg(feature = "server")]
mod server;
mod types;
mod validation;

#[cfg(feature = "server")]
pub use server::*;

pub use portable::{
    EXPORT_FORMAT, EXPORT_FORMAT_VERSION, EXPORT_SCHEMA, PortableCategory, PortableExport,
    PortableExportError,
};
pub use receipt::{
    RECEIPT_PAYLOAD_TYPE, RECEIPT_TYPE, ReceiptError, ReceiptSigner, ReceiptVerifier, pae,
};
pub use types::*;
pub use validation::{
    CustomIdentifierType, IdentifierType, NormalizedIdentifier, NormalizedRequest, ValidationError,
    normalize_request, validate_idempotency_key, validate_subject_reference,
};

/// The supported HTTP contract version.
pub const CONTRACT_VERSION: &str = "1";

// Compiles the README's examples so they cannot drift from the API.
#[doc = include_str!("../README.md")]
#[cfg(doctest)]
struct ReadmeDoctests;
