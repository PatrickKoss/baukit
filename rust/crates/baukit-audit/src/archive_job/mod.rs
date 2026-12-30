//! Moves old entries out of PostgreSQL into an archive store.

#[cfg(test)]
#[path = "tests/activity_fixture.rs"]
mod activity_fixture;
mod activity_run;
mod activity_segment;
mod activity_service;
mod activity_verify;
mod budget;
mod chain_run;
mod chain_segment;
mod cleanup;
mod error;
#[cfg(test)]
#[path = "tests/fixture.rs"]
mod fixture;
mod job;
mod limits;
mod lines;
mod ownership;
mod partial;
mod postgres;
mod postgres_activity;
mod postgres_activity_verify;
mod postgres_cleanup;
mod postgres_feed_keys;
mod postgres_ownership;
mod postgres_request_work;
mod postgres_requests;
mod postgres_verify;
mod request_job;
mod request_part;
mod segment;
mod service;
mod store_id;
mod stores;
mod trace;
mod verify;

pub use activity_segment::{
    ActivityBlock, ActivitySegment, ArchivedActivity, ArchivedActor, open_activity_block,
};
pub use activity_service::{ActivityArchive, ActivityStretch, ArchivedFeeds};
pub use chain_segment::ChainSegment;
pub use cleanup::RemovedFromArchive;
pub use error::AuditArchiveError;
pub(crate) use job::describe_archive_metrics;
pub use job::{
    ARCHIVE_BROKEN_CHAINS_METRIC, ARCHIVE_CLAIMED_METRIC, ARCHIVE_JOB_TYPE,
    ARCHIVE_LAST_VERIFIED_METRIC, ARCHIVE_OLDEST_DUE_METRIC, ARCHIVE_OLDEST_DUE_UPDATED_METRIC,
    ARCHIVE_OLDEST_HELD_METRIC, ARCHIVE_OLDEST_HELD_UPDATED_METRIC, ARCHIVE_REFUSED_METRIC,
    ARCHIVE_RUNS_METRIC, AuditArchiveJob,
};
pub use postgres_feed_keys::ActivityFeedKeyRows;
pub use postgres_request_work::activity_request_purges;
pub use postgres_requests::PostgresActivityRequests;
pub use request_job::{ACTIVITY_REQUEST_JOB_TYPE, ActivityRequestJob, ActivityRequestNotice};
pub use segment::{SegmentError, SegmentKind, SegmentObject, SegmentPart};
pub use service::{ArchivedChains, AuditArchive};
pub use store_id::StoreId;
pub use stores::{ArchiveStores, NamedStore};
pub use verify::VerifiedArchives;
