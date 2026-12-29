use std::{
    future::ready,
    sync::{Mutex, MutexGuard},
};

use baukit_audit::Via;
use baukit_auth::{
    access::Caller,
    pending_action::{
        MAX_LISTED_PENDING_ACTIONS, MAX_OPEN_PENDING_ACTIONS, NewPendingAction, PendingAction,
        PendingActionError, PendingActionState, PendingActionStore, PendingActionStoreError,
        REJECTED_QUESTION_PAUSE,
    },
};
use baukit_core::clock::{Clock, SystemClock};
use uuid::Uuid;

/// In-memory [`PendingActionStore`] for tests that need questions and approvals without PostgreSQL.
///
/// The closure runs an approved action. What it returns as an error is the answer of the approval, and
/// the action still waits, as after a rollback. It must not call the store. The fake reads no
/// credentials, so tell it with [`end_credential`](Self::end_credential) when one ends.
///
/// ```
/// use baukit_test::InMemoryPendingActionStore;
///
/// let store = InMemoryPendingActionStore::new(|action| {
///     assert_eq!(action.kind, "note.delete");
///     Ok(())
/// });
/// ```
pub struct InMemoryPendingActionStore<R, C = SystemClock> {
    runner: R,
    clock: C,
    state: Mutex<StoreState>,
}

struct StoreState {
    actions: Vec<Stored>,
    ended: Vec<Via>,
    failure: Option<PendingActionStoreError>,
}

struct Stored {
    action: PendingAction,
    payload_hash: [u8; 32],
    object_hash: Option<[u8; 32]>,
}

impl<R> InMemoryPendingActionStore<R>
where
    R: Fn(&PendingAction) -> Result<(), PendingActionError> + Send + Sync + 'static,
{
    /// Creates an empty store that runs approved actions with `runner`.
    #[must_use]
    pub const fn new(runner: R) -> Self {
        Self {
            runner,
            clock: SystemClock,
            state: Mutex::new(StoreState {
                actions: Vec::new(),
                ended: Vec::new(),
                failure: None,
            }),
        }
    }
}

impl<R, C> InMemoryPendingActionStore<R, C> {
    /// Reads the current time from `clock`.
    #[must_use]
    pub fn with_clock<D: Clock>(self, clock: D) -> InMemoryPendingActionStore<R, D> {
        InMemoryPendingActionStore {
            runner: self.runner,
            clock,
            state: self.state,
        }
    }

    /// Ends the API token or OAuth client `via`, as its revoke or expiry does: the list hides its open
    /// actions, and an approval cancels them.
    pub fn end_credential(&self, via: Via) {
        self.lock().ended.push(via);
    }

    /// Makes every later operation fail.
    pub fn fail_with(&self, error: PendingActionStoreError) {
        self.lock().failure = Some(error);
    }

    fn check_session(&self, caller: &Caller) -> Result<(), PendingActionError> {
        if caller.is_session() {
            self.check()
        } else {
            Err(PendingActionError::PermissionDenied)
        }
    }

    fn check(&self) -> Result<(), PendingActionError> {
        match &self.lock().failure {
            Some(error) => Err(error.clone().into()),
            None => Ok(()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, StoreState> {
        self.state.lock().unwrap_or_else(|poisoned| {
            self.state.clear_poison();
            poisoned.into_inner()
        })
    }
}

impl<R, C> InMemoryPendingActionStore<R, C>
where
    R: Fn(&PendingAction) -> Result<(), PendingActionError> + Send + Sync + 'static,
    C: Clock,
{
    fn answer_ask(&self, question: NewPendingAction) -> Result<PendingAction, PendingActionError> {
        let now = self.clock.now();
        let mut state = self.lock();
        let (owner_id, via) = (question.owner_id(), question.via());
        let of_credential =
            |stored: &Stored| stored.action.owner_id == owner_id && stored.action.via == via;
        for stored in state.actions.iter_mut().filter(|stored| {
            of_credential(stored)
                && stored.action.state == PendingActionState::Pending
                && !stored.action.is_open_at(now)
        }) {
            stored.action = stored
                .action
                .clone()
                .decided(PendingActionState::Cancelled, now);
        }
        let open: Vec<_> = state
            .actions
            .iter()
            .filter(|stored| of_credential(stored) && stored.action.is_open_at(now))
            .collect();
        if let Some(known) = open
            .iter()
            .find(|stored| stored.payload_hash == *question.payload_hash())
        {
            return Ok(known.action.clone());
        }
        if state.actions.iter().any(|stored| {
            of_credential(stored)
                && stored.action.state == PendingActionState::Rejected
                && stored.payload_hash == *question.payload_hash()
                && stored
                    .action
                    .decided_at
                    .is_some_and(|at| at > now - REJECTED_QUESTION_PAUSE)
        }) {
            return Err(PendingActionError::Rejected);
        }
        let object_hash = question.object_hash().copied();
        let is_older = |stored: &Stored| {
            of_credential(stored)
                && stored.action.is_open_at(now)
                && object_hash.is_some()
                && stored.object_hash == object_hash
        };
        let staying = open.iter().filter(|stored| !is_older(stored)).count();
        if staying >= MAX_OPEN_PENDING_ACTIONS {
            return Err(PendingActionError::TooMany);
        }
        for stored in state.actions.iter_mut().filter(|stored| is_older(stored)) {
            stored.action = stored
                .action
                .clone()
                .decided(PendingActionState::Cancelled, now);
        }
        let payload_hash = *question.payload_hash();
        let action = question.into_action(Uuid::now_v7(), now);
        state.actions.push(Stored {
            action: action.clone(),
            payload_hash,
            object_hash,
        });
        Ok(action)
    }

    fn answer_list(&self, owner_id: Uuid) -> Vec<PendingAction> {
        let now = self.clock.now();
        let state = self.lock();
        let mut listed: Vec<_> = state
            .actions
            .iter()
            .map(|stored| &stored.action)
            .filter(|action| action.owner_id == owner_id)
            .filter(|action| {
                action.state != PendingActionState::Pending
                    || (action.is_open_at(now) && !state.ended.contains(&action.via))
            })
            .cloned()
            .collect();
        listed.sort_by_key(|action| {
            let newest_first = std::cmp::Reverse((action.created_at, action.id));
            (action.state != PendingActionState::Pending, newest_first)
        });
        listed.truncate(MAX_LISTED_PENDING_ACTIONS);
        listed
    }

    fn answer_export(&self, owner_id: Uuid) -> Vec<PendingAction> {
        let state = self.lock();
        let actions = state.actions.iter().map(|stored| &stored.action);
        let mut exported: Vec<_> = actions
            .filter(|action| action.owner_id == owner_id)
            .cloned()
            .collect();
        exported.sort_by_key(|action| (action.created_at, action.id));
        exported
    }

    fn decide(
        &self,
        decider: &Caller,
        owner_id: Uuid,
        action_id: Uuid,
        wanted: PendingActionState,
    ) -> Result<PendingAction, PendingActionError> {
        let now = self.clock.now();
        let mut state = self.lock();
        let StoreState { actions, ended, .. } = &mut *state;
        let stored = actions
            .iter_mut()
            .find(|stored| stored.action.owner_id == owner_id && stored.action.id == action_id)
            .ok_or(PendingActionError::NotFound)?;
        stored.action.check_open_at(now)?;
        if wanted == PendingActionState::Done {
            let needed = &stored.action.permissions;
            if !needed.iter().all(|needed| decider.may_use(needed)) {
                return Err(PendingActionError::PermissionDenied);
            }
            if ended.contains(&stored.action.via) {
                let cancelled = PendingActionState::Cancelled;
                stored.action = stored.action.clone().decided(cancelled, now);
                return Err(PendingActionError::Decided(cancelled));
            }
            (self.runner)(&stored.action)?;
        }
        stored.action = stored.action.clone().decided(wanted, now);
        Ok(stored.action.clone())
    }
}

impl<R, C> PendingActionStore for InMemoryPendingActionStore<R, C>
where
    R: Fn(&PendingAction) -> Result<(), PendingActionError> + Send + Sync + 'static,
    C: Clock,
{
    fn ask(
        &self,
        action: NewPendingAction,
    ) -> impl Future<Output = Result<PendingAction, PendingActionError>> + Send {
        ready(self.check().and_then(|()| self.answer_ask(action)))
    }

    fn list_for_owner(
        &self,
        reader: &Caller,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<Vec<PendingAction>, PendingActionError>> + Send {
        ready(
            self.check_session(reader)
                .map(|()| self.answer_list(owner_id)),
        )
    }

    fn export_for_owner(
        &self,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<Vec<PendingAction>, PendingActionError>> + Send {
        ready(self.check().map(|()| self.answer_export(owner_id)))
    }

    fn approve(
        &self,
        approver: &Caller,
        owner_id: Uuid,
        action_id: Uuid,
    ) -> impl Future<Output = Result<PendingAction, PendingActionError>> + Send {
        ready(
            self.check_session(approver).and_then(|()| {
                self.decide(approver, owner_id, action_id, PendingActionState::Done)
            }),
        )
    }

    fn reject(
        &self,
        decider: &Caller,
        owner_id: Uuid,
        action_id: Uuid,
    ) -> impl Future<Output = Result<PendingAction, PendingActionError>> + Send {
        ready(
            self.check_session(decider).and_then(|()| {
                self.decide(decider, owner_id, action_id, PendingActionState::Rejected)
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeSet,
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use baukit_auth::{
        ApiToken, Principal,
        access::{Caller, Permission},
        pending_action::{
            MAX_OPEN_PENDING_ACTIONS, NewPendingAction, PENDING_ACTION_LIFETIME,
            PendingActionError, PendingActionState, PendingActionStore, REJECTED_QUESTION_PAUSE,
        },
    };
    use baukit_core::clock::Clock;
    use jiff::{SignedDuration, Timestamp};
    use serde_json::json;
    use uuid::Uuid;

    use super::InMemoryPendingActionStore;

    #[derive(Clone)]
    struct StepClock(Arc<Mutex<Timestamp>>);

    impl StepClock {
        fn new(at: Timestamp) -> Self {
            Self(Arc::new(Mutex::new(at)))
        }

        fn advance(&self, by: SignedDuration) {
            let mut now = self.0.lock().expect("clock lock");
            *now += by;
        }
    }

    impl Clock for StepClock {
        fn now(&self) -> Timestamp {
            *self.0.lock().expect("clock lock")
        }

        fn instant(&self) -> std::time::Instant {
            std::time::Instant::now()
        }
    }

    const ITEMS_DELETE: Permission = Permission::new("items:delete").askable();
    const OWNER_A: Uuid = Uuid::from_u128(1);
    const OWNER_B: Uuid = Uuid::from_u128(2);

    fn token_caller(owner_id: Uuid, token_id: Uuid) -> Caller {
        Caller::from_principal(&Principal::from_stored_api_token(
            "alice",
            ApiToken {
                id: token_id,
                owner_id,
                name: "Agent".to_owned(),
                display_prefix: "bk_test".to_owned(),
                grants: BTreeSet::from(["items:delete".to_owned()]),
                ask_first: BTreeSet::from(["items:delete".to_owned()]),
                write_limit_per_day: None,
                spend_limit_per_day: None,
                created_at: Timestamp::UNIX_EPOCH,
                expires_at: None,
                last_used_at: None,
                revoked_at: None,
            },
        ))
    }

    #[tokio::test]
    async fn approval_runs_once_and_blocks_agents_other_owners_and_lost_roles() {
        let runs = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&runs);
        let store = InMemoryPendingActionStore::new(move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .with_clock(StepClock::new(Timestamp::UNIX_EPOCH));

        let agent = token_caller(OWNER_A, Uuid::from_u128(10));
        let session = Caller::from_principal(&Principal::new("alice").with_session());
        let no_delete_session = Caller::from_principal(&Principal::new("alice").with_session())
            .with_user_permissions(["items:read"]);

        let q1 = NewPendingAction::new(
            OWNER_A,
            &agent,
            "item.delete",
            &[ITEMS_DELETE],
            json!({"id": 1}),
        )
        .expect("valid question");
        let a1 = store.ask(q1).await.expect("stored");

        assert!(matches!(
            store.approve(&agent, OWNER_A, a1.id).await,
            Err(PendingActionError::PermissionDenied)
        ));
        assert!(matches!(
            store.reject(&agent, OWNER_A, a1.id).await,
            Err(PendingActionError::PermissionDenied)
        ));
        assert!(matches!(
            store.approve(&session, OWNER_B, a1.id).await,
            Err(PendingActionError::NotFound)
        ));
        assert!(matches!(
            store.approve(&no_delete_session, OWNER_A, a1.id).await,
            Err(PendingActionError::PermissionDenied)
        ));
        assert_eq!(runs.load(Ordering::SeqCst), 0);

        let done = store
            .approve(&session, OWNER_A, a1.id)
            .await
            .expect("approved");
        assert_eq!(done.state, PendingActionState::Done);
        assert_eq!(done.payload, None);
        assert_eq!(runs.load(Ordering::SeqCst), 1);

        assert!(matches!(
            store.approve(&session, OWNER_A, a1.id).await,
            Err(PendingActionError::Decided(PendingActionState::Done))
        ));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn approval_cancels_the_question_of_an_ended_credential_and_an_expired_one() {
        let runs = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&runs);
        let clock = StepClock::new(Timestamp::UNIX_EPOCH);
        let store = InMemoryPendingActionStore::new(move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .with_clock(clock.clone());
        let agent = token_caller(OWNER_A, Uuid::from_u128(10));
        let session = Caller::from_principal(&Principal::new("alice").with_session());

        let q2 = NewPendingAction::new(
            OWNER_A,
            &agent,
            "item.delete",
            &[ITEMS_DELETE],
            json!({"id": 2}),
        )
        .expect("valid question");
        let a2 = store.ask(q2).await.expect("stored");
        store.end_credential(a2.via);
        assert!(matches!(
            store.approve(&session, OWNER_A, a2.id).await,
            Err(PendingActionError::Decided(PendingActionState::Cancelled))
        ));
        assert_eq!(runs.load(Ordering::SeqCst), 0);

        let agent2 = token_caller(OWNER_A, Uuid::from_u128(11));
        let q3 = NewPendingAction::new(
            OWNER_A,
            &agent2,
            "item.delete",
            &[ITEMS_DELETE],
            json!({"id": 3}),
        )
        .expect("valid question");
        let a3 = store.ask(q3).await.expect("stored");
        clock.advance(PENDING_ACTION_LIFETIME);
        assert!(matches!(
            store.approve(&session, OWNER_A, a3.id).await,
            Err(PendingActionError::Decided(PendingActionState::Cancelled))
        ));
        assert_eq!(runs.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn rejection_pauses_repeats_and_open_limit_caps_one_credential() {
        let clock = StepClock::new(Timestamp::UNIX_EPOCH);
        let store = InMemoryPendingActionStore::new(|_| Ok(())).with_clock(clock.clone());
        let agent = token_caller(OWNER_A, Uuid::from_u128(20));
        let session = Caller::from_principal(&Principal::new("alice").with_session());

        let q = || {
            NewPendingAction::new(
                OWNER_A,
                &agent,
                "item.delete",
                &[ITEMS_DELETE],
                json!({"id": "x"}),
            )
            .expect("valid question")
            .about("x")
        };
        let asked = store.ask(q()).await.expect("stored");
        store
            .reject(&session, OWNER_A, asked.id)
            .await
            .expect("rejected");
        assert!(matches!(
            store.ask(q()).await,
            Err(PendingActionError::Rejected)
        ));
        clock.advance(REJECTED_QUESTION_PAUSE + SignedDuration::from_secs(1));
        let reopened = store.ask(q()).await.expect("allowed after pause");
        assert_ne!(reopened.id, asked.id);

        for index in 1..MAX_OPEN_PENDING_ACTIONS {
            let next = NewPendingAction::new(
                OWNER_A,
                &agent,
                "item.delete",
                &[ITEMS_DELETE],
                json!({"id": index}),
            )
            .expect("valid question");
            store.ask(next).await.expect("under limit");
        }
        let overflow = NewPendingAction::new(
            OWNER_A,
            &agent,
            "item.delete",
            &[ITEMS_DELETE],
            json!({"id": "overflow"}),
        )
        .expect("valid question");
        assert!(matches!(
            store.ask(overflow).await,
            Err(PendingActionError::TooMany)
        ));
    }
}
