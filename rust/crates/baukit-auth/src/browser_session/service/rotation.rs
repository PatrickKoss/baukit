//! Rotates the head of a family at the IdP and stores the result.
//!
//! Once the IdP rotated, the stored refresh token is dead there, and sending it again ends the
//! user's session. Only the request that called the IdP knows the new token until its commit. The
//! database locks do not cover that time, because they end with the transaction that failed. So the
//! request commits a [`Reservation`] before it calls the IdP, and nobody else sends the token while
//! the reservation stands.

use std::{sync::Arc, time::Duration};

use baukit_credential_vault::managed::RowWriteError;
use jiff::Timestamp;
use tokio::{
    sync::{OwnedSemaphorePermit, oneshot},
    time::Instant,
};
use tracing::Instrument as _;

use zeroize::Zeroizing;

use super::{
    Clock, IdentityProvider, IdpError, Issued, LOST_RESPONSE_CAP, NewRow, REFRESH_TOKEN_FIELD,
    Revoke, SessionAccess, SessionCredential, SessionError, SessionRow, SessionService,
    SessionStore, SessionTransaction, TokenSet, Tokens, Turn, after, idp_error, locked_match,
};
use crate::{VerificationError, browser_session::crypto};
use baukit_resilience::startup::ErrorChain;

/// Attempts to store a rotated refresh token before the browser gets an answer.
const STORE_ATTEMPTS: u32 = 3;
const STORE_RETRY_DELAY: Duration = Duration::from_millis(50);
/// Between the attempts after that answer.
const LATE_STORE_DELAY: Duration = Duration::from_secs(1);
/// How often, and how many times, a request looks again while another one's reservation stands.
const RESERVATION_POLL: Duration = Duration::from_millis(25);
const RESERVATION_POLLS: u32 = 40;
/// How long the owner of a reservation has to answer a challenge.
const CHALLENGE_WINDOW: Duration = Duration::from_secs(10);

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

/// What a refresh does with the presented cookie: `T` holds the locks, `R` says what rotates.
pub(super) enum Step<T, R = Rotation> {
    Served(Issued),
    Rotate(T, Box<R>),
}

/// The row that says that one request is rotating a head at the IdP.
///
/// It looks like a replaced row whose cookie nobody has, so everything that ends, erases or purges
/// the family takes it along, and no release reads it as a session. Its id follows from the head's.
/// `idle_expires_at` is the head's until another request challenges the reservation, and the end of
/// the challenge after that. An owner that lives withdraws the challenge, so only the reservation
/// of a process that died lapses.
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
    ) -> Result<Option<Self>, sqlx::Error> {
        let row = transaction.lock(crypto::reservation_id(head.id)).await?;
        Ok(row.map(Self))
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

    fn lapsed(&self, now: Timestamp) -> bool {
        now > self.0.idle_expires_at
    }

    fn challenged(mut self, now: Timestamp) -> Self {
        self.0.idle_expires_at = after(now, CHALLENGE_WINDOW).min(self.0.idle_expires_at);
        self
    }

    fn unchallenged(mut self, head: &SessionRow) -> Self {
        self.0.idle_expires_at = head.idle_expires_at;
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

/// What the owner of a reservation finds when it takes the family's locks again.
enum Held<T> {
    /// The head and the reservation stand, and nobody else gets the locks before `T` ends.
    Open(T, Box<SessionRow>),
    /// An earlier commit that reported a failure went through.
    Stored,
    /// A sign-out, a sign-in or an erasure ended the family.
    Ended,
    /// The reservation lapsed, and another request rotated the head or is about to.
    Superseded,
}

/// What the IdP issued for a head, until it is stored.
struct Rotated {
    rotation: Rotation,
    successor: SessionCredential,
    refresh_token: Zeroizing<String>,
    tokens: TokenSet,
}

impl Rotated {
    fn live_refresh_token(&self) -> &Zeroizing<String> {
        self.tokens
            .refresh_token
            .as_ref()
            .unwrap_or(&self.refresh_token)
    }
}

/// Where the request waits for the outcome. The browser may have gone away.
struct Reply(oneshot::Sender<Result<Issued, SessionError>>);

impl Reply {
    fn send(self, outcome: Result<Issued, SessionError>) {
        if self.0.send(outcome).is_err() {
            tracing::debug!("the browser left before its refresh ended");
        }
    }
}

const fn may_store_later(error: &SessionError) -> bool {
    matches!(
        error,
        SessionError::Store(_) | SessionError::Reservation(_) | SessionError::Keys(_)
    )
}

impl<S: SessionStore, P: IdentityProvider, C: Clock> SessionService<S, P, C> {
    /// Refreshes in a detached task, so a dropped request cannot lose a rotated token. The task
    /// holds its turn while a transaction is open during the IdP call. It outlives the answer when
    /// the database does not take the rotated token at once.
    pub(crate) async fn refresh(
        self: &Arc<Self>,
        credential: &SessionCredential,
    ) -> Result<Issued, SessionError> {
        let turn = self.limits.refresh().await?;
        let service = Arc::clone(self);
        let credential = credential.clone();
        let (reply, outcome) = oneshot::channel();
        let refresh = async move {
            service
                .refresh_detached(&credential, turn, Reply(reply))
                .await;
        };
        tokio::spawn(refresh.in_current_span());
        outcome.await.map_err(|_| SessionError::Interrupted)?
    }

    async fn refresh_detached(
        &self,
        credential: &SessionCredential,
        permit: OwnedSemaphorePermit,
        reply: Reply,
    ) {
        if let Err(error) = self.load_keys().await {
            return reply.send(Err(error));
        }
        let mut turn = self.trace.turn().await;
        let (transaction, rotated) = match self.rotate_at_idp(&mut turn, credential).await {
            Ok(Step::Served(issued)) => return reply.send(Ok(issued)),
            Ok(Step::Rotate(transaction, rotated)) => (transaction, rotated),
            Err(error) => return reply.send(Err(error)),
        };
        let head = &rotated.rotation.head;
        let mut outcome = self.store(&turn, transaction, head, &rotated).await;
        if let Err(error) = &outcome
            && may_store_later(error)
        {
            tracing::warn!(error = %ErrorChain(error), "storing a rotated refresh token failed; retrying");
            self.trace.store_failed(&turn, head.family_id).await;
        }
        for attempt in 1..STORE_ATTEMPTS {
            if !matches!(&outcome, Err(error) if may_store_later(error)) {
                break;
            }
            self.trace.pause(&mut turn);
            tokio::time::sleep(STORE_RETRY_DELAY * attempt).await;
            self.trace.resume(&mut turn).await;
            outcome = self.store_again(&turn, &rotated).await;
        }
        let unstored = matches!(&outcome, Err(error) if may_store_later(error));
        reply.send(outcome);
        drop(permit);
        if unstored {
            self.store_late(&mut turn, &rotated).await;
        }
    }

    /// Keeps trying after the browser got its answer. The browser still has the cookie of the
    /// presented row, which can fetch the result for [`LOST_RESPONSE_CAP`].
    ///
    /// Each attempt takes a turn of its own, so tokens that nobody can store do not keep other
    /// sessions from refreshing.
    async fn store_late(&self, turn: &mut Turn<'_>, rotated: &Rotated) {
        let family = rotated.rotation.head.family_id;
        let started = Instant::now();
        while started.elapsed() < LOST_RESPONSE_CAP {
            self.trace.pause(turn);
            tokio::time::sleep(LATE_STORE_DELAY).await;
            let Ok(_permit) = self.limits.refresh().await else {
                continue;
            };
            self.trace.resume(turn).await;
            match self.store_again(turn, rotated).await {
                Ok(_) => {
                    tracing::info!(family_id = %family, "stored a rotated refresh token late");
                    return;
                }
                Err(error) if may_store_later(&error) => {
                    tracing::debug!(family_id = %family, error = %ErrorChain(&error), "a rotated refresh token is still not stored");
                }
                Err(error) => {
                    tracing::info!(family_id = %family, error = %ErrorChain(&error), "dropped a rotated refresh token");
                    return;
                }
            }
        }
        tracing::error!(family_id = %family, "rotated refresh token could not be stored");
    }

    /// Answers without the IdP, or rotates the head there under a reservation. The transaction it
    /// returns holds the locks since before the IdP call.
    async fn rotate_at_idp(
        &self,
        turn: &mut Turn<'_>,
        credential: &SessionCredential,
    ) -> Result<Step<S::Transaction, Rotated>, SessionError> {
        let successor = SessionCredential::generate(&self.random)?;
        let rotation = match self.reserve(turn, credential, &successor).await? {
            Step::Served(issued) => return Ok(Step::Served(issued)),
            Step::Rotate((), rotation) => *rotation,
        };
        let (transaction, head) = match self.hold(&rotation.head, &successor).await? {
            Held::Open(transaction, head) => (transaction, head),
            Held::Ended => return Err(SessionError::SessionExpired),
            Held::Stored | Held::Superseded => return Err(SessionError::RotationPending),
        };
        let refresh_token = match self.open(&head, REFRESH_TOKEN_FIELD).await {
            Ok(refresh_token) => refresh_token,
            Err(error) => {
                self.release(transaction, &head).await;
                return Err(error);
            }
        };
        let tokens = match self.idp.refresh(&refresh_token).await {
            Ok(tokens) => tokens,
            Err(IdpError::InvalidGrant) => {
                return Err(self.end_refused(turn, transaction, &rotation).await);
            }
            Err(error) => {
                self.release(transaction, &head).await;
                return Err(idp_error(error));
            }
        };
        let (family, presented) = (head.family_id, rotation.presented.id);
        if rotation.recovers() {
            self.trace.head_recovered(turn, family, presented).await;
        } else {
            self.trace.idp_rotated(turn, family, presented).await;
        }
        let rotated = Rotated {
            rotation,
            successor,
            refresh_token,
            tokens,
        };
        Ok(Step::Rotate(transaction, Box::new(rotated)))
    }

    /// Commits the reservation of the head that the cookie rotates.
    ///
    /// It holds no connection while it waits for the reservation of another request. Past that
    /// wait it challenges the other request, so that the reservation of a dead process lapses.
    async fn reserve(
        &self,
        turn: &mut Turn<'_>,
        credential: &SessionCredential,
        owner: &SessionCredential,
    ) -> Result<Step<()>, SessionError> {
        let access = SessionAccess::Presented(credential.id);
        let mut polls = 0;
        loop {
            let mut transaction = self.store.begin(&access).await?;
            let row = locked_match(&mut transaction, credential).await?;
            let (mut transaction, rotation) = match self.step(turn, transaction, row).await? {
                Step::Served(issued) => return Ok(Step::Served(issued)),
                Step::Rotate(transaction, rotation) => (transaction, rotation),
            };
            let (head, now) = (&rotation.head, rotation.now);
            match Reservation::of(&mut transaction, head).await? {
                Some(pending) if !pending.lapsed(now) => {
                    if polls == RESERVATION_POLLS {
                        if !pending.is_challenged(head) {
                            pending.challenged(now).put(&mut transaction).await?;
                            transaction.commit().await?;
                        }
                        return Err(SessionError::RotationPending);
                    }
                }
                _ => {
                    Reservation::new(head, owner, now)
                        .put(&mut transaction)
                        .await?;
                    transaction.commit().await?;
                    return Ok(Step::Rotate((), rotation));
                }
            }
            drop(transaction);
            polls += 1;
            self.trace.pause(turn);
            tokio::time::sleep(RESERVATION_POLL).await;
            self.trace.resume(turn).await;
        }
    }

    /// Takes the family's locks for the `owner` of the reservation, and withdraws a challenge.
    async fn hold(
        &self,
        head: &SessionRow,
        owner: &SessionCredential,
    ) -> Result<Held<S::Transaction>, SessionError> {
        loop {
            let mut transaction = self.store.begin(&SessionAccess::Presented(head.id)).await?;
            let Some(head) = transaction.lock(head.id).await? else {
                return Ok(Held::Ended);
            };
            if head.rotated_to == Some(owner.id) {
                return Ok(Held::Stored);
            }
            if head.revoked_at.is_some() {
                return Ok(Held::Ended);
            }
            if head.rotated_to.is_some() {
                return Ok(Held::Superseded);
            }
            match Reservation::of(&mut transaction, &head).await? {
                Some(reservation) if reservation.is_owned_by(owner) => {
                    if !reservation.is_challenged(&head) {
                        return Ok(Held::Open(transaction, Box::new(head)));
                    }
                    reservation
                        .unchallenged(&head)
                        .put(&mut transaction)
                        .await?;
                    transaction.commit().await?;
                }
                _ => return Ok(Held::Superseded),
            }
        }
    }

    /// Ends the reservation of a head that did not rotate.
    async fn release(&self, mut transaction: S::Transaction, head: &SessionRow) {
        let released = async {
            Reservation::end(&mut transaction, head).await?;
            transaction.commit().await
        };
        if let Err(error) = released.await {
            tracing::warn!(
                family_id = %head.family_id,
                error = %ErrorChain(&error),
                "the reservation of a rotation stays until another request challenges it"
            );
        }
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

    /// Stores the rotation after a failed attempt, unless the family ended meanwhile. Nobody else
    /// knows the new token, so it is revoked here then.
    async fn store_again(
        &self,
        turn: &Turn<'_>,
        rotated: &Rotated,
    ) -> Result<Issued, SessionError> {
        self.load_keys().await?;
        let head = &rotated.rotation.head;
        match self.hold(head, &rotated.successor).await? {
            Held::Open(transaction, head) => self.store(turn, transaction, &head, rotated).await,
            Held::Stored => {
                self.trace
                    .committed(turn, head.family_id, rotated.successor.id)
                    .await;
                Ok(self.issued(rotated))
            }
            Held::Ended => {
                self.trace.store_abandoned(turn, head.family_id).await;
                self.revoke_at_idp(Some(rotated.live_refresh_token().clone()))
                    .await;
                Err(SessionError::SessionExpired)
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
                self.release(transaction, head).await;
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
        let verified_id_token = self.refreshed_id_token(head, tokens).await?;
        let previous_id_token = self.open_id_token(head).await?;
        let id_token = verified_id_token.or(previous_id_token.as_ref());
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
        transaction
            .mark_presented(rotation.presented.id, rotation.now)
            .await?;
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
                    error = %ErrorChain(&error),
                    "the refreshed ID token cannot be verified yet; keeping the previous one"
                );
                Ok(None)
            }
            Err(error) => Err(idp_error(error)),
        }
    }
}
