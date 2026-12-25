mod config;
mod export;
mod metrics;
mod product;
mod router;
mod store;
mod worker;

pub use config::{DataSubjectConfig, DataSubjectError};
pub use metrics::DATA_SUBJECT_REQUESTS_TOTAL;
pub use product::{
    DataSubjectExportProduct, DataSubjectProduct, ErasureReport, ExportCategory, LocalSubject,
    NoExport,
};
pub use router::{authenticated_routes, discovery_routes};
pub use store::{PostgresDataSubjectStore, purges};
pub use worker::DataSubjectHandler;

/// Copy after the jobs and erasure migrations in the product's migration sequence.
pub const POSTGRES_MIGRATION_SQL: &str = include_str!("../../migrations/0001_data_subject.sql");
/// Apply after [`POSTGRES_MIGRATION_SQL`] to enable export storage.
pub const POSTGRES_EXPORTS_MIGRATION_SQL: &str =
    include_str!("../../migrations/0002_data_subject_exports.sql");
/// Apply after [`POSTGRES_EXPORTS_MIGRATION_SQL`]. A claim that ends an expired job no longer waits
/// for the attempt that still works on its operation.
pub const POSTGRES_EXPIRED_ATTEMPT_MIGRATION_SQL: &str =
    include_str!("../../migrations/0004_data_subject_expired_attempt.sql");
/// Apply after [`POSTGRES_EXPIRED_ATTEMPT_MIGRATION_SQL`]. A cancelled job ends its operation as
/// failed.
pub const POSTGRES_CANCELLED_JOB_MIGRATION_SQL: &str =
    include_str!("../../migrations/0005_data_subject_cancelled_job.sql");
/// Durable job kind for export execution.
pub const EXPORT_JOB_TYPE: &str = "data-subject.export";
/// Durable job kind for erasure execution.
pub const ERASURE_JOB_TYPE: &str = "data-subject.erasure";
/// Durable job kind that waits for identity deletion before signing the result.
pub const FINALIZATION_JOB_TYPE: &str = "data-subject.finalize";
/// Maximum rows removed by one purge call.
pub const MAX_PURGE_BATCH_SIZE: u32 = 10_000;
