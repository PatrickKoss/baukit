use std::{
    collections::{BTreeMap, HashSet},
    num::{NonZeroU32, NonZeroU64},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use baukit_core::{
    maintenance::cutoff,
    pagination::{Page, PageParams},
};
use jiff::Timestamp;
use uuid::Uuid;

use super::{
    ACTIVITY_RETENTION, ActivityAction, ActivityActor, ActivityEntry, ActivityError,
    ActivityFilter, ActivityLog, FeedOwner, NewActivity, RecordedActor, ViaFilter,
    entry::{Draft, Subject},
    filter::PageQuery,
};
use crate::Via;

/// [`ActivityLog`] held in memory with the merge, filter, page and retention rules of
/// `PostgresActivityLog`, behind the `test-support` feature.
///
/// `tests/activity/adapter_vs_fake.rs` holds it equal to the PostgreSQL adapter on generated
/// command streams. Ids are random within a millisecond, so two entries of one millisecond have no
/// fixed order in either adapter. Clones share one log.
#[derive(Clone, Debug, Default)]
pub struct MemoryActivityLog {
    state: Arc<Mutex<State>>,
}

#[derive(Debug, Default)]
struct State {
    feeds: HashSet<FeedOwner>,
    entries: BTreeMap<Uuid, Stored>,
}

#[derive(Debug)]
struct Stored {
    owner: FeedOwner,
    subject: Subject,
    member_erased: bool,
    occurred_at: Timestamp,
    count: i64,
}

impl MemoryActivityLog {
    /// Creates an empty log.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    fn record(&mut self, draft: Draft) {
        self.feeds.insert(draft.owner);
        if let ActivityActor::Member(account) = draft.subject.actor {
            self.feeds.insert(FeedOwner::Account(account));
        }
        let repeated = draft.merges.and_then(|range| {
            self.entries
                .range_mut(range.first..range.end)
                .rev()
                .map(|(_, entry)| entry)
                .find(|entry| {
                    entry.owner == draft.owner
                        && entry.subject == draft.subject
                        && !entry.member_erased
                })
        });
        if let Some(entry) = repeated {
            entry.count = entry.count.saturating_add(draft.count);
            return;
        }
        self.entries.insert(
            draft.id,
            Stored {
                owner: draft.owner,
                subject: draft.subject,
                member_erased: false,
                occurred_at: draft.occurred_at,
                count: draft.count,
            },
        );
    }

    fn forget(&mut self, owner: FeedOwner) -> bool {
        self.entries.retain(|_, entry| entry.owner != owner);
        if let FeedOwner::Account(account) = owner {
            for entry in self.entries.values_mut() {
                entry.member_erased |= entry.subject.actor == ActivityActor::Member(account);
            }
        }
        self.feeds.remove(&owner)
    }

    fn delete_expired(&mut self, now: Timestamp, limit: NonZeroU32) -> u64 {
        let end = cutoff(now, ACTIVITY_RETENTION);
        let limit = usize::try_from(limit.get()).unwrap_or(usize::MAX);
        let expired: Vec<Uuid> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.occurred_at < end)
            .map(|(id, _)| *id)
            .take(limit)
            .collect();
        for id in &expired {
            self.entries.remove(id);
        }
        u64::try_from(expired.len()).unwrap_or(u64::MAX)
    }
}

impl Stored {
    fn shown(&self, id: Uuid) -> Result<ActivityEntry, ActivityError> {
        let count = u64::try_from(self.count).ok().and_then(NonZeroU64::new);
        Ok(ActivityEntry {
            id,
            occurred_at: self.occurred_at,
            action: self.subject.action.clone(),
            outcome: self.subject.outcome,
            actor: match self.subject.actor {
                ActivityActor::Owner => RecordedActor::Owner,
                ActivityActor::Member(_) if self.member_erased => RecordedActor::FormerMember,
                ActivityActor::Member(account) => RecordedActor::Member(account),
                ActivityActor::Support => RecordedActor::Support,
                ActivityActor::System => RecordedActor::System,
            },
            via: self.subject.via,
            target_kind: self.subject.target_kind.clone(),
            target_id: self.subject.target_id,
            count: count.ok_or(ActivityError::Corrupt("count is not positive"))?,
            decision: self.subject.decision,
        })
    }

    fn made(&self, via: ViaFilter) -> bool {
        match via {
            ViaFilter::OwnSession => {
                self.subject.actor == ActivityActor::Owner && self.subject.via == Via::Session
            }
            ViaFilter::Credential(id) => {
                matches!(self.subject.via, Via::ApiToken(own) | Via::OauthClient(own) if own == id)
            }
        }
    }

    fn matches(&self, owner: FeedOwner, filter: &ActivityFilter) -> bool {
        self.owner == owner
            && (filter.actions.is_empty() || filter.actions.contains(&self.subject.action))
            && filter.via.is_none_or(|via| self.made(via))
            && (filter.target_id.is_none() || filter.target_id == self.subject.target_id)
    }
}

impl ActivityLog for MemoryActivityLog {
    async fn record<A: ActivityAction>(
        &self,
        activity: NewActivity<A>,
        at: Timestamp,
    ) -> Result<(), ActivityError> {
        let draft = Draft::new(&activity, at)?;
        self.state().record(draft);
        Ok(())
    }

    async fn list(
        &self,
        owner: FeedOwner,
        filter: &ActivityFilter,
        page: &PageParams,
    ) -> Result<Page<ActivityEntry>, ActivityError> {
        let query = PageQuery::new(owner, filter, page)?;
        let limit = usize::try_from(query.fetch_limit()?).unwrap_or(usize::MAX);
        let state = self.state();
        let rows = state
            .entries
            .iter()
            .rev()
            .filter(|(id, entry)| {
                **id >= query.first && **id < query.end && entry.matches(owner, query.filter)
            })
            .take(limit)
            .map(|(id, entry)| entry.shown(*id))
            .collect::<Result<_, _>>()?;
        query.page_of(rows)
    }

    async fn forget(&self, owner: FeedOwner) -> Result<bool, ActivityError> {
        Ok(self.state().forget(owner))
    }

    async fn delete_expired(
        &self,
        now: Timestamp,
        limit: NonZeroU32,
    ) -> Result<u64, ActivityError> {
        Ok(self.state().delete_expired(now, limit))
    }
}
