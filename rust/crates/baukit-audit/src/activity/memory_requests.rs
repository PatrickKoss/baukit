use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use baukit_core::clock::{Clock, SystemClock};
use uuid::Uuid;

use super::{
    ACTIVITY_RESULT_LIFE, ActivityEntry, ActivityError, ActivityPeriod, ActivityRequest,
    ActivityRequestError, ActivityRequestState, ActivityRequester, ActivityRequests,
    ActivityResultPage,
    request_rules::{PART_ENTRIES, StoredState, admit, listed},
};

#[derive(Clone, Debug)]
struct Stored {
    request: ActivityRequest,
    state: StoredState,
    entries: Vec<ActivityEntry>,
}

/// The requests of each account that has a feed.
type Accounts = BTreeMap<Uuid, Vec<Stored>>;

/// In-memory [`ActivityRequests`] for tests. The test does the work of the worker with [`Self::finish`].
#[derive(Clone, Debug, Default)]
pub struct MemoryActivityRequests<C = SystemClock> {
    accounts: Arc<Mutex<Accounts>>,
    clock: C,
}

impl<C: Clock> MemoryActivityRequests<C> {
    #[must_use]
    pub fn new(clock: C) -> Self {
        Self {
            accounts: Arc::default(),
            clock,
        }
    }

    /// Gives `account` a feed. Without one it can ask for nothing.
    pub fn add_feed(&self, account: Uuid) {
        self.accounts().entry(account).or_default();
    }

    /// Gives an open request its result, newest entry first.
    pub fn finish(&self, request: Uuid, entries: Vec<ActivityEntry>) {
        let expires_at = self.clock.now() + ACTIVITY_RESULT_LIFE;
        self.close(request, StoredState::Ready { expires_at }, entries);
    }

    /// Lets an open request fail.
    pub fn fail(&self, request: Uuid) {
        self.close(request, StoredState::Failed, Vec::new());
    }

    fn close(&self, request: Uuid, state: StoredState, entries: Vec<ActivityEntry>) {
        let mut accounts = self.accounts();
        let open = accounts
            .values_mut()
            .flatten()
            .find(|stored| stored.request.id == request && stored.state == StoredState::Queued);
        if let Some(stored) = open {
            stored.state = state;
            stored.entries = entries;
        }
    }

    fn accounts(&self) -> MutexGuard<'_, Accounts> {
        self.accounts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn as_of_now(&self, stored: &[Stored]) -> Vec<ActivityRequest> {
        let now = self.clock.now();
        stored
            .iter()
            .map(|Stored { request, state, .. }| ActivityRequest {
                state: state.at(request.created_at, now),
                ..*request
            })
            .collect()
    }
}

impl<C: Clock> ActivityRequests for MemoryActivityRequests<C> {
    async fn ask(
        &self,
        requester: ActivityRequester<'_>,
        period: ActivityPeriod,
    ) -> Result<ActivityRequest, ActivityRequestError> {
        let mut accounts = self.accounts();
        let made = accounts
            .get_mut(&requester.account)
            .ok_or(ActivityRequestError::NoFeed)?;
        let now = self.clock.now();
        admit(&self.as_of_now(made), now)?;
        let request = ActivityRequest {
            id: Uuid::new_v4(),
            period,
            created_at: now,
            state: ActivityRequestState::Queued,
        };
        made.push(Stored {
            request,
            state: StoredState::Queued,
            entries: Vec::new(),
        });
        Ok(request)
    }

    async fn list(&self, account: Uuid) -> Result<Vec<ActivityRequest>, ActivityError> {
        let accounts = self.accounts();
        let made = accounts.get(&account).map(|made| self.as_of_now(made));
        Ok(listed(made.unwrap_or_default(), self.clock.now()))
    }

    async fn read(
        &self,
        account: Uuid,
        request: Uuid,
        number: u32,
    ) -> Result<Option<ActivityResultPage>, ActivityError> {
        let now = self.clock.now();
        let accounts = self.accounts();
        let found = accounts.get(&account).into_iter().flatten().find(|stored| {
            let state = stored.state.at(stored.request.created_at, now);
            stored.request.id == request && matches!(state, ActivityRequestState::Ready { .. })
        });
        let (Some(stored), Ok(index)) = (found, usize::try_from(number)) else {
            return Ok(None);
        };
        let mut pages = stored.entries.chunks(PART_ENTRIES).skip(index);
        let entries = match pages.next() {
            Some(entries) => entries.to_vec(),
            None if index == 0 => Vec::new(),
            None => return Ok(None),
        };
        let next = pages.next().and_then(|_| number.checked_add(1));
        Ok(Some(ActivityResultPage { entries, next }))
    }
}
