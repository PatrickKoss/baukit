//! The reservations of this instance, and the task that answers their challenges.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use baukit_core::error_text::error_without_values;
use tokio::{sync::watch, time::Instant};
use tracing::{Instrument as _, Span};
use uuid::Uuid;

use super::{
    Clock, IdentityProvider, SessionCredential, SessionRow, SessionService, SessionStore, crypto,
};
use crate::browser_session::store::Claim;

/// How often this instance looks for challenges, once a rotation takes that long. It counts from
/// the start of the last look, so a look that hangs delays the next one no further.
const ANSWER_INTERVAL: Duration = Duration::from_secs(1);
/// How long the commit of a reservation may still arrive after its request got an error.
const LATE_RESERVATION: Duration = Duration::from_secs(30);

/// Reservations by the id of their owner's credential.
type Claims = BTreeMap<Uuid, Claim>;

#[derive(Clone, Default)]
struct State {
    /// The refreshes that run, also before they reserve and while they store late.
    refreshes: usize,
    /// The rotation is neither stored nor given up. The database may not have the row yet.
    open: Claims,
    /// Nothing went to the IdP, and the database may have the reservation or get it yet.
    released: BTreeMap<Uuid, Released>,
    answering: bool,
}

#[derive(Clone)]
struct Released {
    claim: Claim,
    /// Since when the database answers that it has no such row to delete.
    missing_since: Option<Instant>,
}

/// The reservations that this instance answers for.
#[derive(Clone)]
pub(in crate::browser_session::service) struct Owned(Arc<watch::Sender<State>>);

impl Default for Owned {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(State::default())))
    }
}

/// The refreshes of one process whose new token is not stored yet.
///
/// Get it from [`BrowserSessionState::pending_rotations`] and await [`stored`](Self::stored)
/// when the process stops.
///
/// [`BrowserSessionState::pending_rotations`]: crate::browser_session::BrowserSessionState::pending_rotations
#[derive(Clone)]
pub struct PendingRotations(Owned);

impl PendingRotations {
    /// Waits until each refresh ended and its new token is stored or given up, which can take 5 minutes while the
    /// database is away. A session whose token is lost with the process signs its user out.
    pub async fn stored(self) {
        let mut state = self.0.0.subscribe();
        let _ = state.wait_for(|state| state.refreshes == 0).await;
    }

    /// Waits until this many refreshes run. The arrival of each is known by then.
    #[cfg(test)]
    pub(in crate::browser_session) async fn running(&self, refreshes: usize) {
        let mut state = self.0.0.subscribe();
        let _ = state.wait_for(|state| state.refreshes == refreshes).await;
    }
}

impl std::fmt::Debug for PendingRotations {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PendingRotations")
            .field("count", &self.0.0.borrow().open.len())
            .finish()
    }
}

/// A refresh that runs, until it is dropped.
pub(super) struct Refreshing(Owned);

impl Drop for Refreshing {
    fn drop(&mut self) {
        self.0.0.send_modify(|state| state.refreshes -= 1);
    }
}

/// Answers for a reservation until it is dropped.
pub(super) struct Owning {
    owned: Owned,
    owner: Uuid,
}

impl Owning {
    /// Gives up a reservation that the database has or may get. The task that answers deletes it.
    pub(super) fn release(self) {
        self.owned.0.send_modify(|state| {
            if let Some(claim) = state.open.remove(&self.owner) {
                let released = Released {
                    claim,
                    missing_since: None,
                };
                state.released.insert(self.owner, released);
            }
        });
    }
}

impl Drop for Owning {
    fn drop(&mut self) {
        self.owned.0.send_modify(|state| {
            state.open.remove(&self.owner);
        });
    }
}

/// The task that answers. Another one can start once it is dropped.
struct Answering {
    owned: Owned,
    ended: bool,
}

impl Answering {
    /// The claims to answer for, or `None` when there are none and the task ends.
    fn claims(&mut self) -> Option<State> {
        let mut claims = None;
        self.owned.0.send_if_modified(|state| {
            state.answering = !(state.open.is_empty() && state.released.is_empty());
            claims = state.answering.then(|| state.clone());
            false
        });
        self.ended = claims.is_none();
        claims
    }
}

impl Drop for Answering {
    fn drop(&mut self) {
        if !self.ended {
            self.owned.0.send_modify(|state| state.answering = false);
        }
    }
}

impl Owned {
    pub(in crate::browser_session::service) fn pending(&self) -> PendingRotations {
        PendingRotations(self.clone())
    }

    pub(super) fn refreshing(&self) -> Refreshing {
        self.0.send_modify(|state| state.refreshes += 1);
        Refreshing(self.clone())
    }

    /// Call it before the commit of the reservation, whose outcome may stay unknown.
    pub(super) fn claim(&self, head: &SessionRow, owner: &SessionCredential) -> Owning {
        let claim = Claim {
            id: crypto::reservation_id(head.id),
            owner: owner.secret_hash(),
            unchallenged: head.idle_expires_at,
        };
        self.0.send_modify(|state| {
            state.open.insert(owner.id, claim);
        });
        Owning {
            owned: self.clone(),
            owner: owner.id,
        }
    }

    /// `None` while a task answers.
    fn start_answering(&self) -> Option<Answering> {
        self.0
            .send_if_modified(|state| !std::mem::replace(&mut state.answering, true))
            .then(|| Answering {
                owned: self.clone(),
                ended: false,
            })
    }

    /// The database took the end of the `asked` reservations and deleted some of the rows.
    fn answered(&self, asked: &BTreeMap<Uuid, Released>, deleted: &[Uuid]) {
        let now = Instant::now();
        self.0.send_modify(|state| {
            state.released.retain(|owner, released| {
                if !asked.contains_key(owner) {
                    return true;
                }
                let since = *released.missing_since.get_or_insert(now);
                !deleted.contains(&released.claim.id) && now - since < LATE_RESERVATION
            });
        });
    }
}

impl<S: SessionStore, P: IdentityProvider, C: Clock> SessionService<S, P, C> {
    /// Starts the task that answers, unless one runs. It goes on after a panic, because the other
    /// reservations of this instance need it.
    pub(super) fn answer_challenges(self: &Arc<Self>) {
        let Some(answering) = self.owned.start_answering() else {
            return;
        };
        let service = Arc::clone(self);
        let answers = async move {
            let rounds = Arc::clone(&service).answer_until_done(answering);
            if let Err(error) = tokio::spawn(rounds.instrument(Span::none())).await
                && error.is_panic()
            {
                tracing::error!("the task that answers for unstored rotations panicked");
                service.answer_challenges();
            }
        };
        tokio::spawn(answers.instrument(Span::none()));
    }

    async fn answer_until_done(self: Arc<Self>, mut answering: Answering) {
        let mut answers = self.store.answers(self.limits.answers());
        let mut next = Instant::now() + ANSWER_INTERVAL;
        loop {
            tokio::time::sleep_until(next).await;
            next = Instant::now() + ANSWER_INTERVAL;
            let Some(claims) = answering.claims() else {
                return;
            };
            self.answer(&mut answers, &claims).await;
        }
    }

    async fn answer(&self, answers: &mut S::Answers, claims: &State) {
        let open: Vec<_> = claims.open.values().cloned().collect();
        let released = claims.released.values();
        let released: Vec<_> = released.map(|released| released.claim.clone()).collect();
        match self.store.answer(answers, &open, &released).await {
            Ok(deleted) => self.owned.answered(&claims.released, &deleted),
            Err(error) => {
                tracing::warn!(error = %error_without_values(&error), "cannot answer for the rotations that are not stored");
            }
        }
    }
}
