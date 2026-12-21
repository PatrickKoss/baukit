//! Provider-neutral push delivery with an Expo adapter.
//!
//! The crate separates a small [`PushSender`] port from its [`ExpoPushSender`]
//! adapter. Domain code builds [`PushMessage`] values and reads [`PushOutcome`]
//! values; nothing above the port names a provider. Scheduling, quiet hours,
//! and deciding who gets notified stay in the product.
//!
//! # Two-phase delivery
//!
//! Expo answers a send with a *ticket* per notification, then confirms delivery
//! later through a *receipt*. [`ExpoPushSender`] runs both phases per batch, so
//! one call returns [`PushDeliveryStatus::Delivered`] or
//! [`PushDeliveryStatus::Rejected`] wherever Expo has settled, and
//! [`PushDeliveryStatus::Accepted`] where it has not. Never resend on
//! `Accepted`; the notification is in flight.
//!
//! # Deferred receipts
//!
//! An `Accepted` outcome carries the provider's [`PushTicketId`]. Record those
//! with [`PendingReceiptStore::record_accepted`] and let the product's job
//! runner call [`poll_pending_receipts`], which reads the receipts through the
//! [`PushReceiptSource`] port and invalidates a `DeviceNotRegistered` token
//! that Expo only reported after the send. The crate ships no scheduler.
//!
//! # Device registry
//!
//! A device token stops working once the app is uninstalled. Expo reports that
//! as `DeviceNotRegistered`, which becomes
//! [`PushRejection::DeviceNotRegistered`]. The [`DeviceRegistry`] port stores
//! each owner's tokens and removes the dead ones in one call after a send:
//!
//! ```rust
//! use baukit_push::{DeviceRegistry, PushMessage, PushSender};
//! use jiff::Timestamp;
//!
//! async fn deliver(
//!     sender: &impl PushSender,
//!     registry: &impl DeviceRegistry,
//!     messages: Vec<PushMessage>,
//! ) -> Result<u64, Box<dyn std::error::Error>> {
//!     let sent_at = Timestamp::now();
//!     let outcomes = sender.send(messages).await?;
//!     Ok(registry.invalidate_dead_tokens(&outcomes, sent_at).await?)
//! }
//! ```
//!
//! The registry also registers, rotates, unregisters, lists, and erases
//! tokens, and caps devices per owner by evicting the least recently
//! registered. The optional `sqlx-postgres` feature adds
//! `PostgresDeviceRegistry` over the schema in
//! [`POSTGRES_PUSH_DEVICES_MIGRATION_SQL`]. [`DeviceToken`] redacts itself in
//! `Debug`, so [`PushMessage`] and [`PushOutcome`] are safe to log, and no
//! error carries a token.
//!
//! # Sign-off without a session
//!
//! A device whose session the provider rejected cannot name its owner any more.
//! [`push_sign_off_router`] serves `POST` [`PUSH_SIGN_OFF_ROUTE`], which takes the
//! device token and its [`DeviceInstallSecret`] and removes that one device.
//!
//! # Daily delivery claims
//!
//! A scheduled sender claims a [`DeliveryClaim`] keyed by owner, local date,
//! and kind before it sends, and releases it if the send fails, so two workers
//! never deliver the same daily notification twice. The [`DeliveryClaimStore`]
//! port is separate from the registry; event-driven senders skip it.
//! Eligibility, copy, quiet hours, and channel choice stay in the product.
//!
//! # Retries
//!
//! Whole-request failures arrive as [`PushError::Transport`] carrying a
//! [`baukit_http::RetryClass`], so an Expo rate limit with a `Retry-After`
//! header reaches the caller as a concrete delay through
//! [`PushError::retry_after`]. [`PushSender::send`] wraps it in a
//! [`PushSendError`] that keeps the outcomes of chunks the provider already
//! took and lists the messages still unsent; retry only those. Per-notification refusals are not errors:
//! inspect [`PushRejection::is_retryable`] on each outcome instead.

#![deny(missing_docs)]

/// Parsers exposed for fuzzing. Not part of the stable API.
#[doc(hidden)]
pub mod internals {
    pub use crate::expo::{PendingTickets, parse_tickets};
}

mod config;
mod delivery_claim;
mod expo;
#[cfg(feature = "test-support")]
mod fake;
mod install_secret;
#[cfg(feature = "test-support")]
mod memory;
mod metrics;
#[cfg(feature = "sqlx-postgres")]
mod owner_erasure;
mod pending_receipt;
mod port;
#[cfg(feature = "sqlx-postgres")]
mod postgres;
mod registry;
mod sign_off;

pub use config::{
    DEFAULT_EXPO_ENDPOINT, MAX_BATCH_SIZE, MAX_RECEIPT_BATCH_SIZE, PushConfig, PushOptions,
    PushOptionsError,
};
pub use delivery_claim::{
    ClaimToken, DeliveryClaim, DeliveryClaimStore, DeliveryKind, MAX_DELIVERY_KIND_LENGTH,
};
pub use expo::ExpoPushSender;
#[cfg(feature = "test-support")]
pub use fake::FakePushSender;
pub use install_secret::{
    DeviceInstallSecret, MAX_INSTALL_SECRET_LENGTH, MIN_INSTALL_SECRET_LENGTH, TakeoverDecision,
    takeover_decision,
};
#[cfg(feature = "test-support")]
pub use memory::{MemoryDeliveryClaimStore, MemoryDeviceRegistry, MemoryPendingReceiptStore};
pub use metrics::{PUSH_NOTIFICATIONS_TOTAL, PUSH_RECEIPTS_TOTAL};
pub use pending_receipt::{
    PendingReceipt, PendingReceiptStore, RECEIPT_POLL_DELAY, RECEIPT_RETENTION, ReceiptPoll,
    ReceiptPollError, accepted_receipts, poll_pending_receipts,
};
pub use port::{
    MAX_PUSH_TICKET_ID_LENGTH, PushDeliveryStatus, PushError, PushMessage, PushOutcome,
    PushReceipt, PushReceiptSource, PushRejection, PushSendError, PushSender, PushTicketId,
};
#[cfg(feature = "sqlx-postgres")]
pub use postgres::{
    PostgresDeliveryClaimStore, PostgresDeviceRegistry, PostgresPendingReceiptStore,
    erase_owner_delivery_claims, erase_owner_pending_receipts, erase_owner_push_devices,
    purge_delivery_claims, purges,
};
pub use registry::{
    DEFAULT_DEVICES_PER_OWNER, DevicePlatform, DeviceRegistration, DeviceRegistry, DeviceTimeZone,
    DeviceToken, MAX_DEVICE_TIME_ZONE_LENGTH, MAX_DEVICE_TOKEN_LENGTH, PushStoreError,
    PushValidationError, RegisteredDevice, RegistrationOutcome, dead_tokens,
};
pub use sign_off::{PUSH_SIGN_OFF_ROUTE, push_sign_off_router};

/// Reference PostgreSQL schema for the `sqlx-postgres` feature's `PostgresDeviceRegistry`.
///
/// Copy this SQL into a product migration; do not execute it dynamically during
/// application startup. Then add the product's owner foreign key with
/// `ON DELETE CASCADE`, as the file's header describes. Without that key, a
/// registration that ends after the erasure stores the device token again, and
/// nothing deletes it for the erased owner.
pub const POSTGRES_PUSH_DEVICES_MIGRATION_SQL: &str =
    include_str!("../migrations/0001_baukit_push_devices.sql");

/// Reference PostgreSQL schema for the `sqlx-postgres` feature's `PostgresDeliveryClaimStore`.
///
/// Only products that send scheduled pushes need it. Copy it into a product
/// migration and add the owner foreign key the file's header describes. Without
/// that key, a claim that starts after the erasure stores a row with the owner ID
/// again, unless the store has `with_device_check`.
pub const POSTGRES_PUSH_DELIVERY_CLAIMS_MIGRATION_SQL: &str =
    include_str!("../migrations/0002_baukit_push_delivery_claims.sql");

/// Reference PostgreSQL schema for the `sqlx-postgres` feature's `PostgresPendingReceiptStore`.
///
/// Only products that poll receipts after the send need it. Copy it into a
/// product migration, followed by
/// [`POSTGRES_PUSH_PENDING_RECEIPT_OWNERS_MIGRATION_SQL`].
pub const POSTGRES_PUSH_PENDING_RECEIPTS_MIGRATION_SQL: &str =
    include_str!("../migrations/0003_baukit_push_pending_receipts.sql");

/// Reference PostgreSQL migration that adds the owner to each pending ticket.
///
/// Apply it after [`POSTGRES_PUSH_PENDING_RECEIPTS_MIGRATION_SQL`] and add the
/// owner foreign key the file's header describes, so erasing an owner removes
/// the device tokens their pending tickets hold. Without that key, a send that
/// ends after the erasure stores the device token again.
pub const POSTGRES_PUSH_PENDING_RECEIPT_OWNERS_MIGRATION_SQL: &str =
    include_str!("../migrations/0004_baukit_push_pending_receipt_owners.sql");

/// Reference PostgreSQL migration that adds per-install secrets to device rows.
///
/// Apply it after [`POSTGRES_PUSH_PENDING_RECEIPT_OWNERS_MIGRATION_SQL`]. It is safe on a live
/// database: a nullable column without a rewrite, and a check that
/// [`POSTGRES_PUSH_VALIDATE_INSTALL_SECRET_HASH_MIGRATION_SQL`] validates.
pub const POSTGRES_PUSH_INSTALL_SECRETS_MIGRATION_SQL: &str =
    include_str!("../migrations/0005_baukit_push_install_secrets.sql");

/// Reference PostgreSQL migration that stores each delivery claim's token.
///
/// Apply it after [`POSTGRES_PUSH_INSTALL_SECRETS_MIGRATION_SQL`]. It adds a nullable column
/// without a table rewrite.
pub const POSTGRES_PUSH_DELIVERY_CLAIM_IDS_MIGRATION_SQL: &str =
    include_str!("../migrations/0006_baukit_push_delivery_claim_ids.sql");

/// Reference PostgreSQL migration that validates the install secret length check.
///
/// Apply it after [`POSTGRES_PUSH_DELIVERY_CLAIM_IDS_MIGRATION_SQL`]. It scans `push_devices`
/// without blocking writes.
pub const POSTGRES_PUSH_VALIDATE_INSTALL_SECRET_HASH_MIGRATION_SQL: &str =
    include_str!("../migrations/0007_baukit_push_validate_install_secret_hash.sql");

// Compiles the README's examples so they cannot drift from the API.
#[doc = include_str!("../README.md")]
#[cfg(doctest)]
struct ReadmeDoctests;
