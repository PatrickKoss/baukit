//! Moves old entries out of PostgreSQL into an archive store.

#[cfg(test)]
mod activity_fixture;
mod activity_run;
mod activity_segment;
mod activity_service;
mod chain_run;
mod chain_segment;
mod cleanup;
mod error;
#[cfg(test)]
mod fixture;
mod limits;
mod lines;
mod postgres;
mod postgres_activity;
mod postgres_cleanup;
mod postgres_feed_keys;
mod segment;
mod service;
mod stores;

pub use activity_segment::{
    ActivityBlock, ActivitySegment, ArchivedActivity, ArchivedActor, open_activity_block,
};
pub use activity_service::{ActivityArchive, ArchivedFeeds};
pub use chain_segment::ChainSegment;
pub use cleanup::RemovedFromArchive;
pub use error::AuditArchiveError;
pub use postgres_feed_keys::ActivityFeedKeyRows;
pub use segment::{SegmentError, SegmentKind, SegmentObject, SegmentPart};
pub use service::{ArchivedChains, AuditArchive};
pub use stores::ArchiveStores;
