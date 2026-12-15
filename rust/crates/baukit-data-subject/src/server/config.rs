use baukit_core::clock::SystemClock;
use std::{collections::BTreeSet, sync::Arc};

use baukit_audit::NoAuditEvents;
use baukit_config::Secret;
use baukit_erasure::{ErasureService, PostgresErasureStore};
use jiff::SignedDuration;

use crate::{
    CONTRACT_VERSION, DiscoveryDocument, IdentifierType, Limits, OperationKind, ReceiptKey,
    ReceiptKeyStatus, ReceiptSigner, ReceiptVerifier, Scopes, Service,
};

use super::{DataSubjectExportProduct, NoExport};

/// Explicit product configuration. Secrets have no debug representation here.
///
/// `D` is the erasure service's identity deleter and `X` the export product, [`NoExport`]
/// until [`Self::with_export`] sets one. `A` is the erasure service's audit sink, which also
/// records completed exports.
pub struct DataSubjectConfig<D, X = NoExport, A = NoAuditEvents, C = SystemClock> {
    /// Service identity signed into every receipt.
    pub service: Service,
    /// OAuth client IDs allowed to use authenticated routes.
    pub allowed_client_ids: BTreeSet<String>,
    /// Accepted identifier types, also advertised in discovery.
    pub identifier_types: Vec<IdentifierType>,
    /// Advertised validation bounds.
    pub limits: Limits,
    /// Current product signing key.
    pub signer: ReceiptSigner,
    /// Previous public keys needed by retained receipts, all marked previous.
    pub previous_receipt_keys: Vec<ReceiptKey>,
    /// Stable secret with at least 32 bytes for domain-separated request hashes.
    pub hash_key: Secret<String>,
    pub(super) export_product: Option<Arc<X>>,
    /// Export part retention after completion, default seven days.
    pub export_retention: SignedDuration,
    /// Operation and receipt retention, default 400 days.
    pub operation_retention: SignedDuration,
    /// Maximum erasure job attempts, default five.
    pub max_attempts: u32,
    /// Wait for identity deletion after local erasure, default 24 hours, at most 30 days.
    pub identity_deletion_timeout: SignedDuration,
    /// Product fence store and explicit identity retention policy, using the same database.
    pub erasure: ErasureService<D, A, PostgresErasureStore<C>>,
}

impl<D, A, C> DataSubjectConfig<D, NoExport, A, C> {
    /// Starts with default limits, 400-day retention and five job attempts.
    pub fn new(
        service: Service,
        allowed_client_ids: BTreeSet<String>,
        identifier_types: Vec<IdentifierType>,
        signer: ReceiptSigner,
        hash_key: Secret<String>,
        erasure: ErasureService<D, A, PostgresErasureStore<C>>,
    ) -> Self {
        Self {
            service,
            allowed_client_ids,
            identifier_types,
            limits: Limits::default(),
            signer,
            previous_receipt_keys: Vec::new(),
            hash_key,
            operation_retention: SignedDuration::from_hours(24 * 400),
            export_product: None,
            export_retention: SignedDuration::from_hours(24 * 7),
            max_attempts: 5,
            identity_deletion_timeout: SignedDuration::from_hours(24),
            erasure,
        }
    }
}

impl<D, X, A, C> DataSubjectConfig<D, X, A, C> {
    /// Enables export discovery and routes using a product that implements the export port.
    #[must_use]
    pub fn with_export<E: DataSubjectExportProduct>(
        self,
        product: Arc<E>,
    ) -> DataSubjectConfig<D, E, A, C> {
        DataSubjectConfig {
            service: self.service,
            allowed_client_ids: self.allowed_client_ids,
            identifier_types: self.identifier_types,
            limits: self.limits,
            signer: self.signer,
            previous_receipt_keys: self.previous_receipt_keys,
            hash_key: self.hash_key,
            export_product: Some(product),
            export_retention: self.export_retention,
            operation_retention: self.operation_retention,
            max_attempts: self.max_attempts,
            identity_deletion_timeout: self.identity_deletion_timeout,
            erasure: self.erasure,
        }
    }

    pub(super) fn validate(&self, now: jiff::Timestamp) -> Result<(), DataSubjectError> {
        if self.service.name.trim().is_empty()
            || self.service.version.trim().is_empty()
            || self.allowed_client_ids.is_empty()
            || self
                .allowed_client_ids
                .iter()
                .any(|id| id.trim().is_empty())
            || self.identifier_types.is_empty()
            || self
                .identifier_types
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                != self.identifier_types.len()
            || self.limits.max_identifiers == 0
            || self.limits.max_identifier_length == 0
            || self.limits.max_export_part_bytes == 0
            || self.limits.max_export_part_bytes > i64::MAX as u64
            || self.export_retention <= SignedDuration::ZERO
            || now.checked_add(self.export_retention).ok().is_none()
            || self.hash_key.expose().len() < 32
            || self.operation_retention <= SignedDuration::ZERO
            || now.checked_add(self.operation_retention).ok().is_none()
            || self.max_attempts == 0
            || self.max_attempts > i32::MAX as u32
            || self.identity_deletion_timeout <= SignedDuration::ZERO
            || self.identity_deletion_timeout > SignedDuration::from_hours(24 * 30)
            || self
                .previous_receipt_keys
                .iter()
                .any(|key| key.status != ReceiptKeyStatus::Previous)
        {
            return Err(DataSubjectError::Configuration);
        }
        ReceiptVerifier::from_discovery(&self.discovery())
            .map_err(|_| DataSubjectError::Configuration)?;
        Ok(())
    }

    pub(super) fn discovery(&self) -> DiscoveryDocument {
        let mut receipt_keys = vec![self.signer.receipt_key().clone()];
        receipt_keys.extend(self.previous_receipt_keys.clone());
        DiscoveryDocument {
            contract_version: CONTRACT_VERSION.into(),
            service: self.service.clone(),
            operations: if self.export_product.is_some() {
                vec![OperationKind::Erasure, OperationKind::Export]
            } else {
                vec![OperationKind::Erasure]
            },
            identifier_types: self.identifier_types.clone(),
            scopes: Scopes::default(),
            limits: self.limits,
            receipt_keys,
        }
    }
}

/// Safe server failure classes. Database causes and product errors are discarded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DataSubjectError {
    /// Missing or unsafe product configuration.
    #[error("invalid data subject configuration")]
    Configuration,
    /// A database operation failed, without exposing its diagnostic content.
    #[error("data subject database unavailable")]
    Database,
    /// PostgreSQL or its pool serves nobody right now. The same call can succeed later.
    #[error("data subject database is down")]
    Unavailable,
    /// A durable enqueue or lease operation failed.
    #[error("data subject job store unavailable")]
    Jobs,
    /// Stored data or receipt signing failed.
    #[error("invalid data subject stored result")]
    Result,
    /// A serialized record with its category wrapper exceeds the export part limit.
    #[error("data subject export record exceeds part limit")]
    ExportRecordTooLarge,
    /// Part requested while the export is pending.
    #[error("data subject export not ready")]
    ExportNotReady,
    /// The requested part has passed retention.
    #[error("data subject export expired")]
    ExportExpired,
    /// Same client, kind and idempotency key with a different normalized request.
    #[error("data subject idempotency conflict")]
    Conflict,
}

impl From<sqlx::Error> for DataSubjectError {
    fn from(error: sqlx::Error) -> Self {
        tracing::warn!(
            error = baukit_jobs::database_error_without_values(&error),
            "data subject storage failed"
        );
        if baukit_jobs::is_database_outage(&error) {
            return Self::Unavailable;
        }
        Self::Database
    }
}
impl From<baukit_jobs::StoreError> for DataSubjectError {
    fn from(error: baukit_jobs::StoreError) -> Self {
        tracing::warn!(
            error = error.without_values(),
            "data subject job storage failed"
        );
        if error.is_database_outage() {
            return Self::Unavailable;
        }
        Self::Jobs
    }
}
impl From<serde_json::Error> for DataSubjectError {
    fn from(_: serde_json::Error) -> Self {
        Self::Result
    }
}

pub(super) type SharedConfig<D, X, A, C> = Arc<DataSubjectConfig<D, X, A, C>>;
