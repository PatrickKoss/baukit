//! The reservations of this instance, and the task that answers their challenges.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use baukit_resilience::startup::ErrorChain;
use tokio::sync::watch;
use uuid::Uuid;

use super::{
    Clock, IdentityProvider, SessionCredential, SessionRow, SessionService, SessionStore, crypto,
};
use crate::browser_session::store::Claim;

/// How often this instance looks for challenges, once a rotation takes that long.
const ANSWER_INTERVAL: Duration = Duration::from_secs(1);

/// Reservations by the id of their owner's credential.
type Claims = BTreeMap<Uuid, Claim>;

#[derive(Clone, Default)]
struct State {
    /// The rotation is neither stored nor given up.
    open: Claims,
    /// Nothing went to the IdP, and the database did not take the end of the reservation.
    released: Claims,
    answering: bool,
}

/// The reservations that this instance answers for.
#[derive(Clone)]
pub(in crate::browser_session::service) struct Owned(Arc<watch::Sender<State>>);

impl Default for Owned {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(State::default())))
    }
}

/// Answers for a reservation until it is dropped.
pub(super) struct Owning {
    owned: Owned,
    owner: Uuid,
}

impl Owning {
    /// Gives up a reservation that the database still has. The task that answers deletes it.
    pub(super) fn release(self) {
        self.owned.0.send_modify(|state| {
            if let Some(claim) = state.open.remove(&self.owner) {
                state.released.insert(self.owner, claim);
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

    fn deleted(&self, claims: &Claims) {
        self.0.send_modify(|state| {
            state
                .released
                .retain(|owner, _| !claims.contains_key(owner));
        });
    }
}

impl<S: SessionStore, P: IdentityProvider, C: Clock> SessionService<S, P, C> {
    pub(super) fn answer_challenges(self: &Arc<Self>) {
        let Some(mut answering) = self.owned.start_answering() else {
            return;
        };
        let service = Arc::clone(self);
        tokio::spawn(async move {
            let mut connection = S::Answers::default();
            loop {
                tokio::time::sleep(ANSWER_INTERVAL).await;
                let Some(claims) = answering.claims() else {
                    return;
                };
                service.answer(&mut connection, &claims).await;
            }
        });
    }

    async fn answer(&self, connection: &mut S::Answers, claims: &State) {
        let [open, released] = [&claims.open, &claims.released]
            .map(|claims| claims.values().cloned().collect::<Vec<_>>());
        match self.store.answer(connection, &open, &released).await {
            Ok(true) => self.owned.deleted(&claims.released),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(error = %ErrorChain(&error), "cannot answer for the rotations that are not stored");
            }
        }
    }
}
