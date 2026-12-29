use std::{error::Error, num::NonZeroU32, path::PathBuf};

use baukit_audit::{
    ActivityAction, ActivityActor, ActivityEntry, ActivityError, ActivityFilter, ActivityLog,
    FeedOwner, NewActivity, Outcome, Via,
};
use baukit_core::pagination::PageParams;
use jiff::{SignedDuration, Timestamp};
use sqlx::{PgPool, postgres::PgPoolOptions};
use uuid::Uuid;

pub type TestError = Box<dyn Error + Send + Sync>;

const POOL_SIZE: u32 = 12;
const START_SECOND: i64 = 1_800_000_000;

#[derive(Clone, Copy, Debug)]
pub enum Note {
    Updated,
    Deleted,
    Imported,
}

impl ActivityAction for Note {
    fn code(&self) -> &'static str {
        match self {
            Self::Updated => "note.updated",
            Self::Deleted => "note.deleted",
            Self::Imported => "note.imported",
        }
    }

    fn target_kind(&self) -> Option<&'static str> {
        Some("note")
    }

    fn merges_repeats(&self) -> bool {
        matches!(self, Self::Updated)
    }
}

pub fn start() -> Timestamp {
    Timestamp::from_second(START_SECOND).unwrap_or(Timestamp::UNIX_EPOCH)
}

pub fn after(span: SignedDuration) -> Timestamp {
    start().saturating_add(span).unwrap_or(start())
}

pub fn account(number: u128) -> FeedOwner {
    FeedOwner::Account(Uuid::from_u128(number))
}

pub fn note(owner: FeedOwner, action: Note, target: u128) -> NewActivity<Note> {
    NewActivity {
        owner,
        actor: ActivityActor::Owner,
        via: Via::ApiToken(Uuid::from_u128(500)),
        action,
        target: Some(Uuid::from_u128(target)),
        count: NonZeroU32::MIN,
        outcome: Outcome::Succeeded,
        decision: None,
    }
}

/// 90 days around the start of the tests.
pub fn everything() -> Result<ActivityFilter, ActivityError> {
    let half = SignedDuration::from_hours(45 * 24);
    ActivityFilter::new(after(-half), after(half))
}

pub async fn entries<L: ActivityLog>(
    log: &L,
    owner: FeedOwner,
) -> Result<Vec<ActivityEntry>, ActivityError> {
    let page = log
        .list(owner, &everything()?, &PageParams::default())
        .await?;
    Ok(page.items)
}

pub fn counts(entries: &[ActivityEntry]) -> Vec<(&str, u64)> {
    entries
        .iter()
        .map(|entry| (entry.action.as_str(), entry.count.get()))
        .collect()
}

pub async fn fixture() -> Result<(baukit_test::PostgresTestContainer, PgPool), TestError> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let container = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPoolOptions::new()
        .max_connections(POOL_SIZE)
        .connect(container.connection_url())
        .await?;
    Ok((container, pool))
}
