//! The activity feed: what happened in an account, for its owner to read.

mod entry;
mod error;
mod filter;
mod ids;
#[cfg(feature = "test-support")]
mod memory;
mod port;
#[cfg(feature = "postgres")]
mod postgres;
#[cfg(all(test, feature = "postgres"))]
mod postgres_plan_tests;
mod security;

pub use entry::{
    ActivityAction, ActivityActor, ActivityDecision, ActivityEntry, FeedOwner, NewActivity,
    RecordedActor,
};
pub use error::ActivityError;
pub use filter::{ActivityFilter, MAX_ACTIVITY_ACTIONS, MAX_ACTIVITY_PERIOD, ViaFilter};
#[cfg(feature = "test-support")]
pub use memory::MemoryActivityLog;
#[cfg(feature = "postgres")]
pub use port::TransactionalActivityLog;
pub use port::{ACTIVITY_RETENTION, ActivityLog, activity_purges};
#[cfg(feature = "postgres")]
pub use postgres::PostgresActivityLog;
#[cfg(feature = "archive-job")]
pub(crate) use postgres::{EntryColumns, UNKNOWN_ACTOR};
pub use security::{AffectedAccount, SecurityActivity};
