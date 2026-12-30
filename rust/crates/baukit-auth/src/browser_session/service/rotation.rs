//! Rotates the head of a family at the IdP and stores the result.
//!
//! Once the IdP rotated, the stored refresh token is dead there, and sending it again ends the
//! user's session. Only the request that called the IdP knows the new token until its commit. The
//! database locks do not cover that time, because they end with the transaction that failed. So the
//! request commits a [`Reservation`] before it calls the IdP, and nobody else sends the token while
//! the reservation stands.

use std::{pin::pin, sync::Arc, time::Duration};

use baukit_credential_vault::managed::RowWriteError;
use jiff::{SignedDuration, Timestamp};
use tokio::{
    sync::oneshot,
    time::{Instant, timeout, timeout_at},
};
use tracing::{Instrument as _, Span};
use zeroize::Zeroizing;

use super::{
    Clock, IdentityProvider, IdpError, Issued, LOST_RESPONSE_CAP, NewRow, REFRESH_TOKEN_FIELD,
    Revoke, SessionAccess, SessionCredential, SessionError, SessionRow, SessionService,
    SessionStore, SessionTransaction, TokenSet, Tokens, Turn, after, idp_error, locked_match,
};
use crate::{
    VerificationError,
    browser_session::{
        connection_limits::StoreTurn,
        crypto,
        store::{Backend, TimedRow},
    },
};
use baukit_core::error_text::error_without_values;

mod owned;
mod retry;

pub(super) use owned::Owned;
use owned::Owning;
pub use owned::PendingRotations;

use retry::may_store_later;

/// Attempts to store a rotated refresh token before the browser gets an answer.
const STORE_ATTEMPTS: u32 = 3;
const STORE_RETRY_DELAY: Duration = Duration::from_millis(50);
/// Between the attempts after that answer.
const LATE_STORE_DELAY: Duration = Duration::from_secs(1);
/// How long the browser waits for the attempts. The one that runs by then goes on without it.
const STORE_ANSWER_TIMEOUT: Duration = Duration::from_millis(7_500);
/// How long one attempt may take. It gives its connection up then, because the database may never
/// answer on it. The outcome of its commit is unknown, and the next attempt finds out.
const STORE_ATTEMPT_LIMIT: Duration = Duration::from_secs(30);
/// How long the database waits for the next statement of an attempt before it frees the locks.
const STORE_IDLE_LIMIT: Duration = Duration::from_secs(10);
/// How much longer than an IdP request it waits when one runs in the transaction. A fetch of the
/// IdP's keys after that request may exceed it, and then another attempt stores the token.
const IDP_IDLE_MARGIN: Duration = Duration::from_secs(5);
/// How often, and how many times, a request looks again while another one's reservation stands.
const RESERVATION_POLL: Duration = Duration::from_millis(25);
const RESERVATION_POLLS: u32 = 40;
/// How long an owner has to be silent while the database takes writes, until its reservation lapses.
const CHALLENGE_WINDOW: SignedDuration = SignedDuration::from_secs(10);
/// The most of the window that one look at the challenge takes away. The database may have been away
/// for the rest of the time since the last look, and the owner could not answer then. An owner
/// answers within 1.3 seconds and one round with the database once that is back, so an outage hides
/// the answers from two looks. The window takes seven, so two outages end no session.
const LOOK_PROVES: SignedDuration = SignedDuration::from_millis(1_600);

/// The head that a presented cookie rotates.
pub(super) struct Rotation {
    presented: SessionRow,
    head: SessionRow,
    now: Timestamp,
}

impl Rotation {
    pub(super) fn of_head(head: SessionRow, now: Timestamp) -> Self {
        Self {
            presented: head.clone(),
            head,
            now,
        }
    }

    pub(super) fn of_unused_head(presented: SessionRow, head: SessionRow, now: Timestamp) -> Self {
        Self {
            presented,
            head,
            now,
        }
    }

    fn recovers(&self) -> bool {
        self.presented.id != self.head.id
    }
}

/// The cookie of a refresh, and when the request came in.
type Presentation<'a> = (&'a SessionCredential, std::time::Instant);

/// What a refresh does with the presented cookie: `T` holds the locks, `R` says what rotates.
pub(super) enum Step<T, R = Rotation> {
    Served(Issued),
    Rotate(T, Box<R>),
}

/// The row that says that one request is rotating a head at the IdP.
///
/// It looks like a replaced row whose cookie nobody has, so everything that ends, erases or purges
/// the family takes it along, and no release reads it as a session. Its id follows from the head's.
///
/// `idle_expires_at` is the head's until another request challenges the reservation. Then
/// `created_at` is the time of the last look on the database's clock, and `idle_expires_at` lies
/// the rest of the window after it. An owner that reaches the database withdraws the challenge.
struct Reservation(SessionRow);

impl Reservation {
    fn new(head: &SessionRow, owner: &SessionCredential, now: Timestamp) -> Self {
        Self(SessionRow {
            id: crypto::reservation_id(head.id),
            secret_hash: owner.secret_hash(),
            family_id: head.family_id,
            subject: head.subject.clone(),
            tokens: None,
            created_at: now,
            last_used_at: now,
            idle_expires_at: head.idle_expires_at,
            absolute_expires_at: head.absolute_expires_at,
            revoked_at: None,
            rotated_to: Some(head.id),
            grace_expires_at: None,
            grace_until: None,
        })
    }

    async fn of(
        transaction: &mut impl SessionTransaction,
        head: &SessionRow,
    ) -> Result<Option<Found>, sqlx::Error> {
        let found = transaction.read_timed(crypto::reservation_id(head.id));
        Ok(found.await?.map(Found::from))
    }

    /// Like [`Self::of`], and its owner cannot answer until the transaction ends.
    async fn locked(
        transaction: &mut impl SessionTransaction,
        head: &SessionRow,
    ) -> Result<Option<Found>, sqlx::Error> {
        let found = transaction.lock_timed(crypto::reservation_id(head.id));
        Ok(found.await?.map(Found::from))
    }

    async fn end(
        transaction: &mut impl SessionTransaction,
        head: &SessionRow,
    ) -> Result<(), sqlx::Error> {
        let id = crypto::reservation_id(head.id);
        transaction.delete(&head.subject, id).await
    }

    fn is_owned_by(&self, owner: &SessionCredential) -> bool {
        owner.matches(&self.0.secret_hash)
    }

    fn is_challenged(&self, head: &SessionRow) -> bool {
        self.0.idle_expires_at != head.idle_expires_at
    }

    fn lapsed(&self, head: &SessionRow, read_at: Timestamp) -> bool {
        self.is_challenged(head) && !self.remaining(read_at).is_positive()
    }

    /// What is left of the window after a look at `read_at`. The last look was at `created_at`.
    fn remaining(&self, read_at: Timestamp) -> SignedDuration {
        let since = read_at.duration_since(self.0.created_at);
        self.0.idle_expires_at.duration_since(self.0.created_at)
            - since.clamp(SignedDuration::ZERO, LOOK_PROVES)
    }

    /// Takes the time since the last look off the window, or starts one.
    fn challenged(self, head: &SessionRow, read_at: Timestamp) -> Self {
        let remaining = if self.is_challenged(head) {
            self.remaining(read_at)
        } else {
            CHALLENGE_WINDOW
        };
        self.lapses_in(remaining, read_at)
    }

    fn lapses_in(mut self, remaining: SignedDuration, read_at: Timestamp) -> Self {
        self.0.created_at = read_at;
        self.0.last_used_at = read_at;
        self.0.idle_expires_at = read_at + remaining;
        self
    }

    /// Replaces the reservation of the same head, if any.
    async fn put(self, transaction: &mut impl SessionTransaction) -> Result<(), SessionError> {
        transaction.delete(&self.0.subject, self.0.id).await?;
        transaction
            .insert(&self.0)
            .await
            .map_err(|error| match error {
                RowWriteError::Other(cause) => SessionError::Reservation(cause),
                RowWriteError::KeyGone => SessionError::Reservation(error.into()),
            })
    }
}

/// A stored reservation, with the times of [`TimedRow`].
struct Found {
    reservation: Reservation,
    read_at: Timestamp,
    refreshed_at: Timestamp,
}

impl From<TimedRow> for Found {
    fn from(timed: TimedRow) -> Self {
        Self {
            read_at: timed.read_at,
            refreshed_at: timed.refreshed_at,
            reservation: Reservation(timed.row),
        }
    }
}

/// Which head a request may go on with after its reservation lapsed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lapsed {
    /// None. Another request may have sent the refresh token since.
    GiveUp,
    /// One that nobody rotated. The request has its successor's token and sends nothing.
    TakeUnrotated,
}

/// What the owner of a reservation finds when it takes the family's locks again.
enum Held<T> {
    /// The head stands, and nobody else gets the locks before `T` ends. The time is the family's
    /// last refresh, on the database's clock.
    Open(T, Box<SessionRow>, Timestamp),
    /// An earlier commit that reported a failure went through.
    Stored,
    /// A sign-out, a sign-in, a reuse or an erasure ended the family.
    Ended(T),
    /// The reservation lapsed, and another request rotated the head or is about to.
    Superseded,
}

/// The outcome of another attempt to store a rotation.
enum Again {
    Stored(Issued),
    Ended {
        signed_in_again: bool,
        reason: SessionError,
    },
}

/// What the IdP issued for a head, until it is stored.
struct Rotated {
    rotation: Rotation,
    /// The last refresh of the family before this one, on the database's clock.
    refreshed_at: Timestamp,
    successor: SessionCredential,
    refresh_token: Zeroizing<String>,
    tokens: TokenSet,
    _owning: Owning,
}

impl Rotated {
    fn live_refresh_token(&self) -> &Zeroizing<String> {
        self.tokens
            .refresh_token
            .as_ref()
            .unwrap_or(&self.refresh_token)
    }
}

/// A rotation that is not stored although the browser has its answer.
struct Unstored<'t> {
    turn: Turn<'t>,
    rotated: Box<Rotated>,
    span: Span,
}

/// Runs an attempt whose transaction gives its connection up when it is dropped, so the attempt
/// never holds one for longer than the limit.
async fn in_time<T>(
    attempt: impl Future<Output = Result<T, SessionError>>,
) -> Result<T, SessionError> {
    timeout(STORE_ATTEMPT_LIMIT, attempt)
        .await
        .unwrap_or(Err(SessionError::StoreTimedOut))
}

/// Where the request waits for the outcome. The browser may have gone away.
struct Reply(Option<oneshot::Sender<Result<Issued, SessionError>>>);

impl Reply {
    /// Answers, unless the browser has its answer.
    fn send(&mut self, outcome: Result<Issued, SessionError>) {
        if let Some(browser) = self.0.take()
            && browser.send(outcome).is_err()
        {
            tracing::debug!("the browser left before its refresh ended");
        }
    }

    const fn is_sent(&self) -> bool {
        self.0.is_none()
    }

    /// Waits for the attempt to end, and answers in its place when it runs past `due`.
    async fn during<T>(&mut self, due: Instant, attempt: impl Future<Output = T>) -> T {
        let mut attempt = pin!(attempt);
        if let Ok(outcome) = timeout_at(due, &mut attempt).await {
            return outcome;
        }
        self.send(Err(SessionError::StoreTimedOut));
        attempt.await
    }
}

impl<S: SessionStore, P: IdentityProvider, C: Clock> SessionService<S, P, C> {
    /// `arrived` is when the request came in, before it waited for anything.
    ///
    /// Refreshes in a detached task, so a dropped request cannot lose a rotated token. The task
    /// holds its turn while a transaction is open during the IdP call. It outlives the answer when
    /// the database does not take the rotated token at once, and then leaves the request's span.
    pub(crate) async fn refresh(
        self: &Arc<Self>,
        credential: &SessionCredential,
        arrived: std::time::Instant,
    ) -> Result<Issued, SessionError> {
        let refreshing = self.owned.refreshing();
        let turn = self.limits.refresh().await?;
        let service = Arc::clone(self);
        let credential = credential.clone();
        let (reply, outcome) = oneshot::channel();
        let request = Span::current();
        let refresh = async move {
            let _refreshing = refreshing;
            let unstored = service
                .refresh_detached((&credential, arrived), turn, Reply(Some(reply)))
                .instrument(request)
                .await;
            if let Some(Unstored {
                mut turn,
                rotated,
                span,
            }) = unstored
            {
                let store = service.store_late(&mut turn, &rotated);
                store.instrument(span).await;
            }
        };
        tokio::spawn(refresh.instrument(Span::none()));
        outcome.await.map_err(|_| SessionError::Interrupted)?
    }

    /// Answers the browser, and returns the rotation that the database did not take by then.
    async fn refresh_detached(
        self: &Arc<Self>,
        presented: Presentation<'_>,
        connections: StoreTurn,
        mut reply: Reply,
    ) -> Option<Unstored<'_>> {
        if let Err(error) = self.load_keys().await {
            reply.send(Err(error));
            return None;
        }
        let mut turn = self.trace.turn().await;
        let (transaction, rotated) = match self
            .rotate_at_idp(&mut turn, presented, &connections.backend)
            .await
        {
            Ok(Step::Served(issued)) => {
                reply.send(Ok(issued));
                return None;
            }
            Ok(Step::Rotate(transaction, rotated)) => (transaction, rotated),
            Err(error) => {
                reply.send(Err(error));
                return None;
            }
        };
        let head = &rotated.rotation.head;
        let due = Instant::now() + STORE_ANSWER_TIMEOUT;
        let first = in_time(self.store(&turn, transaction, head, &rotated));
        let mut outcome = reply.during(due, first).await;
        if let Err(error) = &outcome
            && may_store_later(error)
        {
            tracing::warn!(error = %error_without_values(error), "storing a rotated refresh token failed; retrying");
            self.trace.store_failed(&turn, head.family_id).await;
        }
        for attempt in 1..STORE_ATTEMPTS {
            if reply.is_sent() || !matches!(&outcome, Err(error) if may_store_later(error)) {
                break;
            }
            self.trace.pause(&mut turn);
            tokio::time::sleep(STORE_RETRY_DELAY * attempt).await;
            self.trace.resume(&mut turn).await;
            let next = self.store_again(&turn, &rotated, &connections.backend);
            outcome = reply.during(due, next).await;
        }
        let unstored = matches!(&outcome, Err(error) if may_store_later(error));
        reply.send(outcome);
        self.trace.pause(&mut turn);
        unstored.then(|| {
            let span = tracing::info_span!(parent: None, "store_rotated_refresh_token");
            span.follows_from(Span::current());
            Unstored {
                turn,
                rotated,
                span,
            }
        })
    }

    /// Keeps trying after the browser got its answer. The browser still has the cookie of the
    /// presented row, which can fetch the result for [`LOST_RESPONSE_CAP`].
    ///
    /// The attempts take turns that refreshes do not use, so neither keeps the other waiting. Past
    /// [`MAX_LATE_STORES`] tokens it gives up at once.
    async fn store_late(&self, turn: &mut Turn<'_>, rotated: &Rotated) {
        let family = rotated.rotation.head.family_id;
        let Some(_place) = self.limits.late_place() else {
            tracing::error!(family_id = %family, "dropped a rotated refresh token, because too many wait for the database");
            return;
        };
        let deadline = Instant::now() + LOST_RESPONSE_CAP;
        while Instant::now() < deadline {
            self.trace.pause(turn);
            tokio::time::sleep(LATE_STORE_DELAY).await;
            let Some(connections) = self.limits.late_store(deadline).await else {
                break;
            };
            self.trace.resume(turn).await;
            let outcome = in_time(self.look_again(turn, rotated, &connections.backend)).await;
            drop(connections);
            match outcome {
                Ok(Again::Stored(_)) => {
                    tracing::info!(family_id = %family, "stored a rotated refresh token late");
                    return;
                }
                Ok(Again::Ended {
                    signed_in_again, ..
                }) => {
                    self.drop_token(turn, rotated, signed_in_again).await;
                    tracing::info!(family_id = %family, "dropped a rotated refresh token, because its session ended");
                    return;
                }
                Err(error) if may_store_later(&error) => {
                    tracing::debug!(family_id = %family, error = %error_without_values(&error), "a rotated refresh token is still not stored");
                }
                Err(error) => {
                    tracing::info!(family_id = %family, error = %error_without_values(&error), "dropped a rotated refresh token");
                    return;
                }
            }
        }
        tracing::error!(family_id = %family, "rotated refresh token could not be stored");
    }

    /// Answers without the IdP, or rotates the head there under a reservation. The transaction it
    /// returns holds the locks since before the IdP call.
    async fn rotate_at_idp(
        self: &Arc<Self>,
        turn: &mut Turn<'_>,
        presented: Presentation<'_>,
        backend: &Backend,
    ) -> Result<Step<S::Transaction, Rotated>, SessionError> {
        let successor = SessionCredential::generate(&self.random)?;
        let (lapsed, owning, rotation) = match self.reserve(turn, presented, &successor).await? {
            Step::Served(issued) => return Ok(Step::Served(issued)),
            Step::Rotate((lapsed, owning), rotation) => (lapsed, owning, *rotation),
        };
        let held = self.hold(&rotation.head, &successor, Lapsed::GiveUp, backend);
        let held = timeout(STORE_ANSWER_TIMEOUT, held)
            .await
            .unwrap_or(Err(SessionError::StoreTimedOut));
        let held = match held {
            Ok(held) => held,
            Err(error) => {
                if lapsed.is_none() {
                    owning.release();
                }
                return Err(error);
            }
        };
        let (transaction, head, refreshed_at) = match held {
            Held::Open(transaction, head, refreshed_at) => (transaction, head, refreshed_at),
            Held::Ended(mut transaction) => {
                return Err(self.ended(&mut transaction, presented.0).await);
            }
            Held::Stored | Held::Superseded => return Err(SessionError::RotationPending),
        };
        let refresh_token = match self.open(&head, REFRESH_TOKEN_FIELD).await {
            Ok(refresh_token) => refresh_token,
            Err(error) => {
                self.give_up(transaction, &head, lapsed, owning).await;
                return Err(error);
            }
        };
        let mut tokens = match self.idp.refresh(&refresh_token).await {
            Ok(tokens) => tokens,
            Err(IdpError::InvalidGrant) => {
                return Err(self.end_refused(turn, transaction, &rotation).await);
            }
            Err(error) => {
                self.give_up(transaction, &head, lapsed, owning).await;
                return Err(idp_error(error));
            }
        };
        let (family, presented) = (head.family_id, rotation.presented.id);
        if rotation.recovers() {
            self.trace.head_recovered(turn, family, presented).await;
        } else {
            self.trace.idp_rotated(turn, family, presented).await;
        }
        match self.refreshed_id_token(&head, &tokens).await {
            Ok(Some(_)) => {}
            Ok(None) => tokens.id_token = None,
            Err(error) => {
                self.give_up(transaction, &head, lapsed, owning).await;
                return Err(error);
            }
        }
        let rotated = Rotated {
            rotation,
            refreshed_at,
            successor,
            refresh_token,
            tokens,
            _owning: owning,
        };
        Ok(Step::Rotate(transaction, Box::new(rotated)))
    }

    /// Commits the reservation of the head that the cookie rotates.
    ///
    /// It holds no connection while it waits for the reservation of another request. Past that
    /// wait it challenges the other request, so that the reservation of a dead process lapses. It
    /// returns a lapsed reservation that it replaced.
    ///
    /// This instance answers for the reservation from before its commit, whose answer may get lost.
    async fn reserve(
        self: &Arc<Self>,
        turn: &mut Turn<'_>,
        presented: Presentation<'_>,
        owner: &SessionCredential,
    ) -> Result<Step<(Option<Found>, Owning)>, SessionError> {
        let (credential, arrived) = presented;
        let access = SessionAccess::Presented(credential.id);
        let mut polls = 0;
        loop {
            let mut transaction = self.store.begin(&access).await?;
            let row = match locked_match(&mut transaction, credential).await {
                Ok(row) => row,
                Err(SessionError::SessionExpired) => {
                    return Err(self.ended(&mut transaction, credential).await);
                }
                Err(error) => return Err(error),
            };
            let (mut transaction, rotation) =
                match self.step(turn, transaction, row, arrived).await? {
                    Step::Served(issued) => return Ok(Step::Served(issued)),
                    Step::Rotate(transaction, rotation) => (transaction, rotation),
                };
            let (head, now) = (&rotation.head, rotation.now);
            let mut found = Reservation::of(&mut transaction, head).await?;
            if let Some(seen) = &found
                && (polls == RESERVATION_POLLS || seen.reservation.lapsed(head, seen.read_at))
            {
                found = Reservation::locked(&mut transaction, head).await?;
            }
            match found {
                Some(found) if !found.reservation.lapsed(head, found.read_at) => {
                    if polls == RESERVATION_POLLS {
                        let looked = found.reservation.challenged(head, found.read_at);
                        looked.put(&mut transaction).await?;
                        transaction.commit().await?;
                        return Err(SessionError::RotationPending);
                    }
                }
                lapsed => {
                    Reservation::new(head, owner, now)
                        .put(&mut transaction)
                        .await?;
                    let owning = self.owned.claim(head, owner);
                    self.answer_challenges();
                    if let Err(error) = transaction.commit().await {
                        if lapsed.is_none() {
                            owning.release();
                        }
                        return Err(error.into());
                    }
                    return Ok(Step::Rotate((lapsed, owning), rotation));
                }
            }
            drop(transaction);
            polls += 1;
            let presented = &rotation.presented;
            let waits = self.trace.waits(turn, presented.family_id, presented.id);
            waits.await;
            self.trace.pause(turn);
            tokio::time::sleep(RESERVATION_POLL).await;
            self.trace.resume(turn).await;
        }
    }

    /// Takes the family's locks for the `owner` of the reservation.
    async fn hold(
        &self,
        head: &SessionRow,
        owner: &SessionCredential,
        lapsed: Lapsed,
        backend: &Backend,
    ) -> Result<Held<S::Transaction>, SessionError> {
        let access = SessionAccess::Presented(head.id);
        let idle = match lapsed {
            Lapsed::GiveUp => self.settings.idp_timeout.saturating_add(IDP_IDLE_MARGIN),
            Lapsed::TakeUnrotated => STORE_IDLE_LIMIT,
        };
        let mut transaction = self
            .store
            .begin_bounded(&access, Arc::clone(backend), idle)
            .await?;
        let head = match transaction.lock(head.id).await? {
            Some(head) if head.revoked_at.is_none() => head,
            _ => return Ok(Held::Ended(transaction)),
        };
        if head.rotated_to == Some(owner.id) {
            return Ok(Held::Stored);
        }
        if head.rotated_to.is_some() {
            return Ok(Held::Superseded);
        }
        let refreshed_at = match Reservation::of(&mut transaction, &head).await? {
            Some(found) if found.reservation.is_owned_by(owner) => found.refreshed_at,
            _ if lapsed == Lapsed::TakeUnrotated => head.created_at,
            _ => return Ok(Held::Superseded),
        };
        Ok(Held::Open(transaction, Box::new(head), refreshed_at))
    }

    /// Ends the reservation of a request that rotated nothing, now or once the database takes it.
    async fn give_up(
        &self,
        transaction: S::Transaction,
        head: &SessionRow,
        lapsed: Option<Found>,
        owning: Owning,
    ) {
        let taken_over = lapsed.is_some();
        if !self.release(transaction, head, lapsed).await && !taken_over {
            owning.release();
        }
    }

    /// Ends the reservation of a head that did not rotate. The owner of a `lapsed` reservation that
    /// it replaced may still have the head's new token, and could not take the locks meanwhile. So
    /// that reservation comes back with a new challenge, which its owner can answer. It returns
    /// whether the database took it.
    async fn release(
        &self,
        mut transaction: S::Transaction,
        head: &SessionRow,
        lapsed: Option<Found>,
    ) -> bool {
        let released = async {
            let own = Reservation::of(&mut transaction, head).await?;
            match lapsed.zip(own) {
                Some((lapsed, own)) => {
                    let earlier = lapsed.reservation;
                    let challenged = earlier.lapses_in(CHALLENGE_WINDOW, own.read_at);
                    challenged.put(&mut transaction).await?;
                }
                None => Reservation::end(&mut transaction, head).await?,
            }
            transaction.commit().await?;
            Ok::<_, SessionError>(())
        };
        if let Err(error) = released.await {
            tracing::warn!(
                family_id = %head.family_id,
                error = %error_without_values(&error),
                "the database did not take the end of a reservation"
            );
            return false;
        }
        true
    }

    /// Ends the family after the IdP refused its refresh token.
    async fn end_refused(
        &self,
        turn: &Turn<'_>,
        mut transaction: S::Transaction,
        rotation: &Rotation,
    ) -> SessionError {
        let family = rotation.head.family_id;
        let ended = async {
            Reservation::end(&mut transaction, &rotation.head).await?;
            transaction.revoke_family(family, rotation.now).await?;
            transaction.commit().await
        };
        if let Err(error) = ended.await {
            return error.into();
        }
        let revoke = if rotation.recovers() {
            Revoke::UnusedHead
        } else {
            Revoke::Idp
        };
        self.trace
            .revoked(turn, family, rotation.presented.id, revoke)
            .await;
        SessionError::SessionExpired
    }

    async fn store_again(
        &self,
        turn: &Turn<'_>,
        rotated: &Rotated,
        backend: &Backend,
    ) -> Result<Issued, SessionError> {
        match in_time(self.look_again(turn, rotated, backend)).await? {
            Again::Stored(issued) => Ok(issued),
            Again::Ended {
                signed_in_again,
                reason,
            } => {
                self.drop_token(turn, rotated, signed_in_again).await;
                Err(reason)
            }
        }
    }

    /// Revokes the new token of a family that ended, because nobody else knows it. The caller has
    /// given its connection back.
    ///
    /// Not once the user signed in again. The IdP may answer that by single sign-on with the
    /// session that this token belongs to, and revoking the token ends that session.
    async fn drop_token(&self, turn: &Turn<'_>, rotated: &Rotated, signed_in_again: bool) {
        let family = rotated.rotation.head.family_id;
        self.trace.store_abandoned(turn, family).await;
        if !signed_in_again {
            let refresh_token = rotated.live_refresh_token().clone();
            self.revoke_at_idp(Some(refresh_token)).await;
        }
    }

    /// Stores the rotation after a failed attempt, unless the family ended meanwhile.
    async fn look_again(
        &self,
        turn: &Turn<'_>,
        rotated: &Rotated,
        backend: &Backend,
    ) -> Result<Again, SessionError> {
        self.load_keys().await?;
        let head = &rotated.rotation.head;
        let held = self.hold(head, &rotated.successor, Lapsed::TakeUnrotated, backend);
        match held.await? {
            Held::Open(transaction, head, _) => self
                .store(turn, transaction, &head, rotated)
                .await
                .map(Again::Stored),
            Held::Stored => {
                self.trace
                    .committed(turn, head.family_id, rotated.successor.id)
                    .await;
                Ok(Again::Stored(self.issued(rotated)))
            }
            Held::Ended(mut transaction) => {
                let signed_in_again = transaction
                    .signed_in_since(&head.subject, head.family_id, rotated.refreshed_at)
                    .await?;
                let presented = rotated.rotation.presented.id;
                let reason = match transaction.erased_session(presented).await? {
                    Some(_) => SessionError::ProfileErased,
                    None => SessionError::SessionExpired,
                };
                Ok(Again::Ended {
                    signed_in_again,
                    reason,
                })
            }
            Held::Superseded => Err(SessionError::RotationPending),
        }
    }

    /// Replaces the `head` by its successor. An error that another attempt cannot help ends the
    /// reservation.
    async fn store(
        &self,
        turn: &Turn<'_>,
        mut transaction: S::Transaction,
        head: &SessionRow,
        rotated: &Rotated,
    ) -> Result<Issued, SessionError> {
        if let Err(error) = self.replace_head(&mut transaction, head, rotated).await {
            if !may_store_later(&error) {
                self.release(transaction, head, None).await;
            }
            return Err(error);
        }
        transaction.commit().await?;
        self.trace
            .committed(turn, head.family_id, rotated.successor.id)
            .await;
        Ok(self.issued(rotated))
    }

    async fn replace_head(
        &self,
        transaction: &mut S::Transaction,
        head: &SessionRow,
        rotated: &Rotated,
    ) -> Result<(), SessionError> {
        let Rotated {
            rotation,
            successor,
            tokens,
            ..
        } = rotated;
        let previous_id_token = self.open_id_token(head).await?;
        let id_token = tokens.id_token.as_ref().or(previous_id_token.as_ref());
        let lifetimes = self.lifetimes(
            rotation.now,
            head.absolute_expires_at,
            tokens.refresh_expires_in,
        );
        let successor = NewRow {
            credential: successor,
            family_id: head.family_id,
            subject: &head.subject,
            tokens: Tokens {
                refresh_token: rotated.live_refresh_token().as_str(),
                id_token: id_token.map(|token| token.as_str()),
                grace_access_token: Some(tokens.access_token.as_str()),
            },
            grace_expires_at: Some(after(rotation.now, tokens.expires_in)),
            now: rotation.now,
            lifetimes: &lifetimes,
        };
        self.insert(transaction, &successor).await?;
        transaction
            .mark_rotated(head.id, successor.credential.id)
            .await?;
        transaction.mark_presented(rotation.presented.id).await?;
        Reservation::end(transaction, head).await?;
        Ok(())
    }

    fn issued(&self, rotated: &Rotated) -> Issued {
        let (rotation, tokens) = (&rotated.rotation, &rotated.tokens);
        let lifetimes = self.lifetimes(
            rotation.now,
            rotation.head.absolute_expires_at,
            tokens.refresh_expires_in,
        );
        Issued {
            access_token: tokens.access_token.clone(),
            expires_at: after(rotation.now, tokens.expires_in),
            expires_in: tokens.expires_in,
            subject: rotation.head.subject.clone(),
            cookie: Some((rotated.successor.clone(), lifetimes.max_age)),
        }
    }

    /// The refreshed ID token, or `None` when the IdP key set cannot verify any token now. The old
    /// refresh token is dead at the IdP by then, so failing would end the session over a key set
    /// outage.
    async fn refreshed_id_token<'t>(
        &self,
        row: &SessionRow,
        tokens: &'t TokenSet,
    ) -> Result<Option<&'t Zeroizing<String>>, SessionError> {
        let Some(id_token) = &tokens.id_token else {
            return Ok(None);
        };
        match self.idp.subject(id_token).await {
            Ok(subject) if subject == row.subject => Ok(Some(id_token)),
            Ok(_) => Err(SessionError::InvalidIdpResponse(IdpError::InvalidResponse(
                "refreshed ID token names another subject",
            ))),
            Err(
                error @ (IdpError::KeysUnavailable(_)
                | IdpError::InvalidIdToken(
                    VerificationError::UnknownKeyId
                    | VerificationError::JwksStatus(_)
                    | VerificationError::JwksRequest(_)
                    | VerificationError::InvalidJwksDocument(_)
                    | VerificationError::InvalidJwk,
                )),
            ) => {
                tracing::warn!(
                    family_id = %row.family_id,
                    error = %error_without_values(&error),
                    "the refreshed ID token cannot be verified yet; keeping the previous one"
                );
                Ok(None)
            }
            Err(error) => Err(idp_error(error)),
        }
    }
}
