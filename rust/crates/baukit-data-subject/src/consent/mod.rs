//! Consent records (GDPR Art. 7(1), TDDDG section 25) and the Global Privacy Control signal.
//!
//! The domain types, the [`ConsentPolicy`] rules and the [`ConsentStore`] port are framework
//! free. The `consent` feature adds the PostgreSQL adapter and the HTTP routes.

mod domain;
#[cfg(feature = "consent")]
mod erasure;
#[cfg(feature = "consent")]
mod http;
mod memory;
mod policy;
#[cfg(feature = "consent")]
mod postgres;
mod service;

pub use domain::{
    ConsentChange, ConsentDecision, ConsentError, ConsentRecord, ConsentSource, PolicyVersion,
    Purpose, current_consents,
};
#[cfg(feature = "consent")]
pub use erasure::withdraw_and_erase_consents;
#[cfg(feature = "consent")]
pub use http::{
    ConsentOpenApi, ConsentRecordDto, GPC_HEADER, consent_routes, consent_routes_with_clock,
    record_global_privacy_control, record_global_privacy_control_with_clock,
};
pub use memory::InMemoryConsentStore;
pub use policy::{ConsentPolicy, global_privacy_control};
#[cfg(feature = "consent")]
pub use postgres::{
    CONSENT_MIGRATION_SQL, PostgresConsentStore, consent_permits, consent_permitted_subjects,
    erase_consents, lock_consents, try_lock_consents,
};
pub use service::{ConsentService, ConsentStore};
