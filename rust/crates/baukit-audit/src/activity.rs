//! The activity feed: what happened in an account, for its owner to read.

mod entry;
mod error;
mod filter;
mod ids;
#[cfg(feature = "test-support")]
mod memory;
#[cfg(feature = "test-support")]
mod memory_requests;
mod port;
#[cfg(feature = "postgres")]
mod postgres;
#[cfg(all(test, feature = "postgres"))]
mod postgres_plan_tests;
#[cfg(any(feature = "archive-job", feature = "test-support"))]
mod request_rules;
mod requests;
mod security;

pub use entry::{
    ActivityAction, ActivityActor, ActivityDecision, ActivityEntry, FeedOwner, NewActivity,
    RecordedActor,
};
pub use error::ActivityError;
pub use filter::{ActivityFilter, MAX_ACTIVITY_ACTIONS, MAX_ACTIVITY_PERIOD, ViaFilter};
#[cfg(feature = "archive-job")]
pub(crate) use ids::{first_id_after, first_id_from, time_of};
#[cfg(feature = "test-support")]
pub use memory::MemoryActivityLog;
#[cfg(feature = "test-support")]
pub use memory_requests::MemoryActivityRequests;
#[cfg(feature = "postgres")]
pub use port::TransactionalActivityLog;
pub use port::{ACTIVITY_RETENTION, ActivityLog, activity_purges};
#[cfg(feature = "postgres")]
pub use postgres::PostgresActivityLog;
#[cfg(feature = "archive-job")]
pub(crate) use postgres::{EntryColumns, UNKNOWN_ACTOR};
#[cfg(feature = "archive-job")]
pub(crate) use request_rules::{PART_ENTRIES, REQUEST_DEADLINE, StoredState, admit, listed};
pub use requests::{
    ACTIVITY_REQUEST_LIMIT, ACTIVITY_REQUEST_WINDOW, ACTIVITY_RESULT_LIFE, ActivityPeriod,
    ActivityRequest, ActivityRequestError, ActivityRequestState, ActivityRequester,
    ActivityRequests, ActivityResultPage,
};
pub use security::{AffectedAccount, SecurityActivity};
