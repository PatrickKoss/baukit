//! Holds `MemoryActivityLog` equal to `PostgresActivityLog` on generated command streams.
//!
//! Entries of one millisecond have no fixed order, so every write moves the clock.
use std::num::NonZeroU32;

use baukit_audit::{
    ActivityActor, ActivityDecision, ActivityEntry, ActivityError, ActivityFilter, ActivityLog,
    Code, FeedOwner, MemoryActivityLog, NewActivity, Outcome, PostgresActivityLog, Via, ViaFilter,
};
use baukit_core::pagination::{Page, PageParams};
use baukit_test::{DifferentialConfig, DifferentialRng, DifferentialSubject, assert_differential};
use jiff::{SignedDuration, Timestamp};
use uuid::Uuid;

use super::support::{Note, TestError, fixture, start};

const OWNERS: u64 = 3;
const DAY_MINUTES: i64 = 24 * 60;

#[derive(Clone, Copy, Debug)]
enum Command {
    Advance { minutes: i64 },
    Record(Write),
    List(Query),
    NextPage,
    Forget { owner: u64 },
    Purge { limit: u32 },
}

#[derive(Clone, Copy, Debug)]
struct Write {
    owner: u64,
    actor: u64,
    via: u64,
    action: u64,
    target: u64,
    count: u32,
    denied: bool,
    decision: u64,
}

#[derive(Clone, Copy, Debug)]
struct Query {
    owner: u64,
    days: i64,
    actions: u64,
    via: u64,
    target: u64,
    limit: i64,
}

fn small(rng: &mut DifferentialRng, bound: u64) -> u32 {
    u32::try_from(rng.below(bound)).unwrap_or(0)
}

fn generate(rng: &mut DifferentialRng) -> Command {
    match rng.below(20) {
        0..=2 => Command::Advance {
            minutes: match rng.below(4) {
                0 => 200 * DAY_MINUTES,
                1 => 30 * DAY_MINUTES,
                _ => i64::from(small(rng, 12)),
            },
        },
        3..=11 => Command::Record(Write {
            owner: rng.below(OWNERS),
            actor: rng.below(5),
            via: rng.below(4),
            action: rng.below(3),
            target: rng.below(3),
            count: small(rng, 3) + 1,
            denied: rng.chance(1, 8),
            decision: rng.below(8),
        }),
        12..=15 => Command::List(Query {
            owner: rng.below(OWNERS),
            days: i64::from(small(rng, 92)) + 1,
            actions: rng.below(4),
            via: rng.below(4),
            target: rng.below(3),
            limit: i64::from(small(rng, 4)) + 1,
        }),
        16..=17 => Command::NextPage,
        18 => Command::Forget {
            owner: rng.below(OWNERS),
        },
        _ => Command::Purge {
            limit: small(rng, 4) + 1,
        },
    }
}

/// Owner 0 and 1 are accounts and members of the organization, owner 2.
fn owner(number: u64) -> FeedOwner {
    let id = Uuid::from_u128(u128::from(number) + 1);
    if number == 2 {
        FeedOwner::Organization(id)
    } else {
        FeedOwner::Account(id)
    }
}

fn activity(write: Write) -> NewActivity<Note> {
    let token = Uuid::from_u128(500);
    NewActivity {
        owner: owner(write.owner),
        actor: match write.actor {
            0 | 1 => ActivityActor::Member(Uuid::from_u128(u128::from(write.actor) + 1)),
            2 => ActivityActor::Support,
            3 => ActivityActor::System,
            _ => ActivityActor::Owner,
        },
        via: match write.via {
            0 => Via::Session,
            1 => Via::ApiToken(token),
            2 => Via::OauthClient(token),
            _ => Via::System,
        },
        action: match write.action {
            0 => Note::Deleted,
            1 => Note::Imported,
            _ => Note::Updated,
        },
        target: (write.target > 0).then(|| Uuid::from_u128(u128::from(write.target))),
        count: NonZeroU32::new(write.count).unwrap_or(NonZeroU32::MIN),
        outcome: if write.denied {
            Outcome::Denied
        } else {
            Outcome::Succeeded
        },
        decision: match write.decision {
            0 => Some(ActivityDecision::Approved(token)),
            1 => Some(ActivityDecision::Rejected(token)),
            _ => None,
        },
    }
}

fn filter(query: Query, now: Timestamp) -> Result<ActivityFilter, ActivityError> {
    let from = now
        .saturating_sub(SignedDuration::from_hours(query.days * 24))
        .unwrap_or(now);
    let code = |value| {
        Code::new(value).map_err(|_| ActivityError::InvalidInput("the test has a wrong code"))
    };
    let actions = match query.actions {
        0 => vec![code("note.updated")?],
        1 => vec![code("note.updated")?, code("note.deleted")?],
        _ => Vec::new(),
    };
    let mut filter = ActivityFilter::new(from, now)?.with_actions(actions)?;
    filter = match query.via {
        0 => filter.with_via(ViaFilter::Credential(Uuid::from_u128(500))),
        1 => filter.with_via(ViaFilter::OwnSession),
        _ => filter,
    };
    if query.target == 0 {
        filter = filter.with_target_id(Uuid::from_u128(1));
    }
    Ok(filter)
}

/// The id of an entry is random, so only the rest of it is compared.
fn shown(page: &Page<ActivityEntry>) -> String {
    let entries: Vec<_> = page
        .items
        .iter()
        .map(|entry| ActivityEntry {
            id: Uuid::nil(),
            ..entry.clone()
        })
        .collect();
    format!("{entries:?} more: {}", page.next_cursor.is_some())
}

struct Driver<L> {
    log: L,
    now: Timestamp,
    next: Option<(FeedOwner, ActivityFilter, PageParams)>,
}

impl<L: ActivityLog> Driver<L> {
    fn new(log: L) -> Self {
        Self {
            log,
            now: start(),
            next: None,
        }
    }

    fn advance(&mut self, span: SignedDuration) {
        self.now = self.now.saturating_add(span).unwrap_or(self.now);
    }

    async fn page(
        &mut self,
        owner: FeedOwner,
        filter: ActivityFilter,
        params: PageParams,
    ) -> Result<String, ActivityError> {
        let page = self.log.list(owner, &filter, &params).await?;
        let shown = shown(&page);
        self.next = page.next_cursor.map(|cursor| {
            let params = PageParams {
                cursor: Some(cursor),
                ..params
            };
            (owner, filter, params)
        });
        Ok(shown)
    }

    async fn run(&mut self, command: Command) -> Result<String, ActivityError> {
        match command {
            Command::Advance { minutes } => {
                self.advance(SignedDuration::from_mins(minutes));
                Ok(String::new())
            }
            Command::Record(write) => {
                self.advance(SignedDuration::from_millis(1));
                let recorded = self.log.record(activity(write), self.now).await;
                recorded.map(|()| String::new())
            }
            Command::List(query) => {
                let filter = filter(query, self.now)?;
                let params = PageParams::new(Some(query.limit), None)?;
                self.page(owner(query.owner), filter, params).await
            }
            Command::NextPage => match self.next.take() {
                Some((owner, filter, params)) => self.page(owner, filter, params).await,
                None => Ok(String::new()),
            },
            Command::Forget { owner: number } => {
                Ok(self.log.forget(owner(number)).await?.to_string())
            }
            Command::Purge { limit } => {
                let limit = NonZeroU32::new(limit).unwrap_or(NonZeroU32::MIN);
                Ok(self.log.delete_expired(self.now, limit).await?.to_string())
            }
        }
    }
}

impl<L: ActivityLog> DifferentialSubject<Command> for Driver<L> {
    type Output = Result<String, String>;

    async fn apply(&mut self, command: &Command) -> Self::Output {
        self.run(*command).await.map_err(|error| error.to_string())
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn memory_log_matches_postgres_on_generated_streams() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let config = DifferentialConfig {
        steps: 80,
        ..DifferentialConfig::default()
    };
    assert_differential(
        config,
        || generate,
        async || {
            sqlx::query("TRUNCATE baukit_activity_feeds, baukit_activity_entries CASCADE")
                .execute(&pool)
                .await
                .map_err(|error| error.to_string())?;
            Ok::<_, String>(Driver::new(PostgresActivityLog::new(pool.clone())))
        },
        async || Ok::<_, String>(Driver::new(MemoryActivityLog::new())),
    )
    .await;
    Ok(())
}
