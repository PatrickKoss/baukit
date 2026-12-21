use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tracing::Instrument as _;

use aws_lc_rs::rand::SystemRandom;
use baukit_credential_vault::{CredentialCipher, managed::ManagedKeyError};
use baukit_resilience::startup::ErrorChain;
use jiff::{SignedDuration, Timestamp};
use tokio::sync::Mutex;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{
    config::normalize_uri,
    connection_limits::ConnectionLimits,
    crypto::{
        self, CryptoError, GRACE_ACCESS_TOKEN_FIELD, ID_TOKEN_FIELD, REFRESH_TOKEN_FIELD,
        SessionCredential, Tokens,
    },
    idp::{IdentityProvider, IdpError, TokenSet},
    store::{SessionAccess, SessionRow, SessionStore, SessionTransaction},
    trace::{Left, Revoke, SessionTrace, Turn},
};
use crate::VerificationError;

/// How long a rotated secret may still fetch its successor's access token.
pub(crate) const GRACE_WINDOW: Duration = Duration::from_secs(10);
/// How long after a cookie was replaced it may recover the responses lost since.
const LOST_RESPONSE_CAP: Duration = Duration::from_secs(5 * 60);
/// Attempts to persist a rotated refresh token before giving up.
const STORE_ATTEMPTS: u32 = 3;
const STORE_RETRY_DELAY: Duration = Duration::from_millis(50);

pub use baukit_core::clock::{Clock, SystemClock};

/// Where the presented cookie's row stands in its family.
enum Presented {
    /// The head, or a row before an [`UnusedHead`] in its grace window.
    Current,
    /// A row before an [`UnusedHead`] that it may recover.
    BeforeUnusedHead,
    /// Any other row that was rotated. `lapsed` when only time ran out: the head is unused.
    Replaced { lapsed: bool },
}

/// The head of a family in which no cookie newer than the presented one got an access token, so
/// the browser may never have received any of them.
struct UnusedHead {
    row: SessionRow,
    /// When the presented row was replaced, which is when the first response got lost.
    replaced_at: Timestamp,
}

impl UnusedHead {
    /// When the browser has to refresh again, while the grace window is open: before the head's
    /// access token expires, and before the cap turns the presented cookie into a reuse.
    fn grace(&self, now: Timestamp) -> Option<Timestamp> {
        let until = self.row.grace_until?;
        let expires_at = self.row.grace_expires_at.filter(|_| now <= until)?;
        Some(expires_at.min(self.recoverable_until()))
    }

    fn recoverable_until(&self) -> Timestamp {
        after(self.replaced_at, LOST_RESPONSE_CAP)
    }

    /// Past the grace window and within the cap, the presented row may rotate the head. The cap
    /// counts from the first lost response, so recoveries do not extend it.
    fn may_recover(&self, now: Timestamp) -> bool {
        self.row.grace_until.is_some_and(|until| now > until)
            && now <= self.recoverable_until()
            && now < self.row.idle_expires_at
            && now < self.row.absolute_expires_at
    }
}

/// An access token for the browser, with the cookie to set when one rotated.
pub(crate) struct Issued {
    pub(crate) access_token: Zeroizing<String>,
    pub(crate) expires_at: Timestamp,
    pub(crate) expires_in: Duration,
    pub(crate) subject: String,
    pub(crate) cookie: Option<(SessionCredential, Duration)>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum SessionError {
    #[error("the authorization grant was rejected")]
    InvalidGrant,
    #[error("the browser session expired")]
    SessionExpired,
    #[error("the IdP is unavailable")]
    IdpUnavailable(#[source] IdpError),
    #[error("browser session storage failed")]
    Store(#[from] sqlx::Error),
    #[error("browser session encryption failed")]
    Crypto(#[from] CryptoError),
    #[error("the data keys of the browser sessions failed")]
    Keys(#[from] ManagedKeyError),
    #[error("the IdP response is invalid")]
    InvalidIdpResponse(#[source] IdpError),
    #[error("too many browser session requests are waiting for the IdP or for a lock")]
    NoTurn,
    #[error("the detached session task did not complete")]
    Interrupted,
}

fn idp_error(error: IdpError) -> SessionError {
    match error {
        IdpError::InvalidGrant => SessionError::InvalidGrant,
        IdpError::Unavailable(_) | IdpError::ClientRefused(_) | IdpError::KeysUnavailable(_) => {
            SessionError::IdpUnavailable(error)
        }
        IdpError::InvalidResponse(_) | IdpError::InvalidIdToken(_) => {
            SessionError::InvalidIdpResponse(error)
        }
    }
}

pub(crate) struct SessionSettings {
    pub(crate) redirect_uris: BTreeSet<String>,
    pub(crate) idle_timeout: Duration,
    pub(crate) absolute_timeout: Duration,
}

impl SessionSettings {
    pub(crate) fn accepts_redirect_uri(&self, redirect_uri: &str) -> bool {
        normalize_uri(redirect_uri).is_some_and(|uri| self.redirect_uris.contains(&uri))
    }
}

pub(crate) struct SessionService<S, P, C = SystemClock> {
    settings: SessionSettings,
    store: S,
    idp: P,
    clock: C,
    limits: ConnectionLimits,
    random: SystemRandom,
    checked_refresh_lifetime: AtomicBool,
    trace: SessionTrace,
}

/// A row whose tokens no key has sealed yet.
struct NewRow<'a> {
    credential: &'a SessionCredential,
    family_id: Uuid,
    subject: &'a str,
    tokens: Tokens<'a>,
    grace_expires_at: Option<Timestamp>,
    now: Timestamp,
    lifetimes: &'a Lifetimes,
}

impl NewRow<'_> {
    fn seal(&self, cipher: &CredentialCipher) -> Result<SessionRow, CryptoError> {
        let id = self.credential.id;
        Ok(SessionRow {
            id,
            secret_hash: self.credential.secret_hash(),
            family_id: self.family_id,
            subject: self.subject.to_owned(),
            tokens: Some(crypto::seal(cipher, id, self.subject, self.tokens)?),
            created_at: self.now,
            last_used_at: self.now,
            idle_expires_at: self.lifetimes.idle_expires_at,
            absolute_expires_at: self.lifetimes.absolute_expires_at,
            revoked_at: None,
            rotated_to: None,
            grace_expires_at: self.grace_expires_at,
            grace_until: self.grace_expires_at.map(|_| after(self.now, GRACE_WINDOW)),
        })
    }
}

struct Lifetimes {
    idle_expires_at: Timestamp,
    absolute_expires_at: Timestamp,
    max_age: Duration,
}

impl<S, P, C> SessionService<S, P, C> {
    #[cfg(feature = "trace-validation")]
    pub(crate) fn set_trace(&mut self, trace: SessionTrace) {
        self.trace = trace;
    }

    pub(crate) const fn clock(&self) -> &C {
        &self.clock
    }
}

impl<S: SessionStore, P: IdentityProvider, C: Clock> SessionService<S, P, C> {
    pub(crate) fn new(
        settings: SessionSettings,
        store: S,
        idp: P,
        clock: C,
        limits: ConnectionLimits,
    ) -> Self {
        Self {
            settings,
            store,
            idp,
            clock,
            limits,
            random: SystemRandom::new(),
            checked_refresh_lifetime: AtomicBool::new(false),
            trace: SessionTrace::disabled(),
        }
    }

    /// Signs in and ends the family of the `previous` cookie, if any.
    pub(crate) async fn exchange(
        self: &Arc<Self>,
        code: &str,
        code_verifier: &str,
        redirect_uri: &str,
        previous: Option<&SessionCredential>,
    ) -> Result<Issued, SessionError> {
        if !self.settings.accepts_redirect_uri(redirect_uri) {
            return Err(SessionError::InvalidGrant);
        }
        let tokens = self
            .idp
            .exchange(code, code_verifier, redirect_uri)
            .await
            .map_err(idp_error)?;
        let id_token = tokens
            .id_token
            .as_ref()
            .ok_or(SessionError::InvalidIdpResponse(IdpError::InvalidResponse(
                "token response lacks an ID token",
            )))?;
        let subject = self.idp.subject(id_token).await.map_err(idp_error)?;
        let refresh_token =
            tokens
                .refresh_token
                .as_ref()
                .ok_or(SessionError::InvalidIdpResponse(IdpError::InvalidResponse(
                    "token response lacks a refresh token",
                )))?;
        let now = self.clock.now();
        let absolute_expires_at = after(now, self.settings.absolute_timeout);
        let credential = SessionCredential::generate(&self.random)?;
        let lifetimes = self.lifetimes(now, absolute_expires_at, tokens.refresh_expires_in);
        let row = NewRow {
            credential: &credential,
            family_id: credential.id,
            subject: &subject,
            tokens: Tokens {
                refresh_token,
                id_token: Some(id_token),
                grace_access_token: None,
            },
            grace_expires_at: None,
            now,
            lifetimes: &lifetimes,
        };
        self.load_keys().await?;
        let turn = self.trace.turn().await;
        let access = SessionAccess::SignIn {
            subject: subject.clone(),
            previous: previous.map(|previous| previous.id),
        };
        let mut transaction = self.begin_in_turn(access).await?;
        let mut ended = None;
        if let Some(previous) = previous
            && let Ok(previous) = locked_match(&mut transaction, previous).await
        {
            transaction.revoke_family(previous.family_id, now).await?;
            ended = Some((previous.family_id, previous.id));
        }
        self.insert(&mut transaction, &row).await?;
        transaction.commit().await?;
        if let Some((family, presented)) = ended {
            self.trace
                .left(&turn, family, presented, Left::SignIn)
                .await;
        }
        self.trace.exchanged(row.family_id, credential.id);
        self.trace.signed_in(&subject).await?;
        Ok(Issued {
            access_token: tokens.access_token.clone(),
            expires_at: after(now, tokens.expires_in),
            expires_in: tokens.expires_in,
            subject,
            cookie: Some((credential, lifetimes.max_age)),
        })
    }

    /// Refreshes in a detached task, so a dropped request cannot lose a rotated token. The
    /// task holds its turn until it ends, because its transaction stays open during the IdP call.
    pub(crate) async fn refresh(
        self: &Arc<Self>,
        credential: &SessionCredential,
    ) -> Result<Issued, SessionError> {
        let turn = self.limits.refresh().await?;
        let service = Arc::clone(self);
        let credential = credential.clone();
        let refresh = async move {
            let _turn = turn;
            service.refresh_detached(&credential).await
        };
        tokio::spawn(refresh.in_current_span())
            .await
            .map_err(|_| SessionError::Interrupted)?
    }

    /// Opens a transaction, and takes a turn first when another one holds its locks.
    ///
    /// The wait runs in a detached task, because PostgreSQL keeps the connection of an abandoned
    /// request waiting. The turn has to last as long.
    async fn begin_in_turn(
        self: &Arc<Self>,
        access: SessionAccess,
    ) -> Result<S::Transaction, SessionError> {
        if let Some(transaction) = self.store.try_begin(&access).await? {
            return Ok(transaction);
        }
        let turn = self.limits.lock_wait().await?;
        let service = Arc::clone(self);
        let begin = async move {
            let _turn = turn;
            service.store.begin(&access).await
        };
        Ok(tokio::spawn(begin.in_current_span())
            .await
            .map_err(|_| SessionError::Interrupted)??)
    }

    async fn refresh_detached(
        &self,
        credential: &SessionCredential,
    ) -> Result<Issued, SessionError> {
        self.load_keys().await?;
        let turn = self.trace.turn().await;
        let mut transaction = self
            .store
            .begin(&SessionAccess::Presented(credential.id))
            .await?;
        let row = locked_match(&mut transaction, credential).await?;
        let now = self.clock.now();
        if let Some(successor) = row.rotated_to {
            return self.replay(&turn, transaction, &row, successor, now).await;
        }
        if now >= row.absolute_expires_at || now >= row.idle_expires_at {
            transaction.revoke_family(row.family_id, now).await?;
            transaction.commit().await?;
            return Err(SessionError::SessionExpired);
        }
        let refresh_token = self.open(&row, REFRESH_TOKEN_FIELD).await?;
        let tokens = match self.idp.refresh(&refresh_token).await {
            Ok(tokens) => tokens,
            Err(IdpError::InvalidGrant) => {
                return Err(self
                    .end_refused(&turn, transaction, &row, now, Revoke::Idp)
                    .await);
            }
            Err(error) => return Err(idp_error(error)),
        };
        self.trace.idp_rotated(&turn, row.family_id, row.id).await;
        let outcome = match self
            .rotate(transaction, &row, row.id, &refresh_token, &tokens, now)
            .await
        {
            Err(error @ (SessionError::Store(_) | SessionError::Keys(_))) => {
                tracing::warn!(error = %error, "storing a rotated refresh token failed; retrying");
                self.retry_rotation(&row, &refresh_token, &tokens, now)
                    .await
            }
            outcome => outcome,
        };
        if let Ok(Issued {
            cookie: Some((successor, _)),
            ..
        }) = &outcome
        {
            self.trace
                .committed(&turn, row.family_id, successor.id)
                .await;
        }
        outcome
    }

    /// Ends the family of the `presented` row after the IdP refused its refresh token.
    async fn end_refused(
        &self,
        turn: &Turn<'_>,
        mut transaction: S::Transaction,
        presented: &SessionRow,
        now: Timestamp,
        revoke: Revoke,
    ) -> SessionError {
        let family = presented.family_id;
        if let Err(error) = transaction.revoke_family(family, now).await {
            return error.into();
        }
        if let Err(error) = transaction.commit().await {
            return error.into();
        }
        self.trace.revoked(turn, family, presented.id, revoke).await;
        SessionError::SessionExpired
    }

    /// Stores the IdP's new tokens after a failed commit. The old token is dead
    /// at the IdP once it rotated, so keeping it would end the session.
    async fn retry_rotation(
        &self,
        row: &SessionRow,
        refresh_token: &str,
        tokens: &TokenSet,
        now: Timestamp,
    ) -> Result<Issued, SessionError> {
        let mut last_error = SessionError::Interrupted;
        for attempt in 1..STORE_ATTEMPTS {
            tokio::time::sleep(STORE_RETRY_DELAY * attempt).await;
            let mut transaction = match self.store.begin(&SessionAccess::Presented(row.id)).await {
                Ok(transaction) => transaction,
                Err(error) => {
                    last_error = SessionError::Store(error);
                    continue;
                }
            };
            let current = match transaction.lock(row.id).await {
                Ok(Some(current)) => current,
                Ok(None) => return Err(SessionError::SessionExpired),
                Err(error) => {
                    last_error = SessionError::Store(error);
                    continue;
                }
            };
            if current.rotated_to.is_some() || current.revoked_at.is_some() {
                return Err(SessionError::SessionExpired);
            }
            match self
                .rotate(transaction, &current, row.id, refresh_token, tokens, now)
                .await
            {
                Err(error @ (SessionError::Store(_) | SessionError::Keys(_))) => {
                    last_error = error;
                }
                outcome => return outcome,
            }
        }
        tracing::error!(family_id = %row.family_id, "rotated refresh token could not be stored");
        Err(last_error)
    }

    /// Replaces the head `row` for a browser that presented the cookie of row `presented`.
    async fn rotate(
        &self,
        mut transaction: S::Transaction,
        row: &SessionRow,
        presented: Uuid,
        refresh_token: &str,
        tokens: &TokenSet,
        now: Timestamp,
    ) -> Result<Issued, SessionError> {
        let verified_id_token = self.refreshed_id_token(row, tokens).await?;
        let previous_id_token = self.open_id_token(row).await?;
        let id_token = verified_id_token.or(previous_id_token.as_ref());
        let refresh_token = tokens
            .refresh_token
            .as_ref()
            .map_or(refresh_token, |token| token.as_str());
        let credential = SessionCredential::generate(&self.random)?;
        let lifetimes = self.lifetimes(now, row.absolute_expires_at, tokens.refresh_expires_in);
        let expires_at = after(now, tokens.expires_in);
        let successor = NewRow {
            credential: &credential,
            family_id: row.family_id,
            subject: &row.subject,
            tokens: Tokens {
                refresh_token,
                id_token: id_token.map(|token| token.as_str()),
                grace_access_token: Some(tokens.access_token.as_str()),
            },
            grace_expires_at: Some(expires_at),
            now,
            lifetimes: &lifetimes,
        };
        self.insert(&mut transaction, &successor).await?;
        transaction.mark_rotated(row.id, credential.id).await?;
        transaction.mark_presented(presented, now).await?;
        transaction.commit().await?;
        Ok(Issued {
            access_token: tokens.access_token.clone(),
            expires_at,
            expires_in: tokens.expires_in,
            subject: row.subject.clone(),
            cookie: Some((credential, lifetimes.max_age)),
        })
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

    async fn replay(
        &self,
        turn: &Turn<'_>,
        mut transaction: S::Transaction,
        row: &SessionRow,
        successor: Uuid,
        now: Timestamp,
    ) -> Result<Issued, SessionError> {
        let unused = unused_head(&mut transaction, successor).await?;
        if let Some(unused) = &unused {
            if let Some(expires_at) = unused.grace(now) {
                return self
                    .serve_grace(turn, transaction, row, unused, expires_at, now)
                    .await;
            }
            if unused.may_recover(now) {
                return self
                    .rotate_unused_head(turn, transaction, row, &unused.row, now)
                    .await;
            }
        }
        let refresh_token = self.revoke_reused(transaction, row, now).await?;
        self.trace
            .revoked(
                turn,
                row.family_id,
                row.id,
                Revoke::Replay {
                    lapsed: unused.is_some(),
                },
            )
            .await;
        self.revoke_at_idp(refresh_token).await;
        Err(SessionError::SessionExpired)
    }

    /// Revokes the family of a replaced cookie that came back, and returns the token that the IdP
    /// still has to revoke.
    async fn revoke_reused(
        &self,
        mut transaction: S::Transaction,
        row: &SessionRow,
        now: Timestamp,
    ) -> Result<Option<Zeroizing<String>>, SessionError> {
        let head = transaction.family_head(row.family_id).await?;
        let refresh_token = self.token_to_revoke(head.as_ref()).await;
        transaction.revoke_family(row.family_id, now).await?;
        transaction.commit().await?;
        tracing::warn!(family_id = %row.family_id, "rotated browser session reused; family revoked");
        Ok(refresh_token)
    }

    /// Serves the head's access token without a cookie, as another tab may hold the head's.
    async fn serve_grace(
        &self,
        turn: &Turn<'_>,
        mut transaction: S::Transaction,
        presented: &SessionRow,
        head: &UnusedHead,
        expires_at: Timestamp,
        now: Timestamp,
    ) -> Result<Issued, SessionError> {
        tracing::info!(family_id = %presented.family_id, "serving the session head's access token to an older cookie");
        let access_token = self.open(&head.row, GRACE_ACCESS_TOKEN_FIELD).await?;
        if !presented.was_presented() {
            transaction.mark_presented(presented.id, now).await?;
            transaction.commit().await?;
        }
        self.trace
            .grace_replay(turn, presented.family_id, presented.id)
            .await;
        Ok(Issued {
            access_token,
            expires_at,
            expires_in: Duration::try_from(expires_at - now).unwrap_or(Duration::ZERO),
            subject: head.row.subject.clone(),
            cookie: None,
        })
    }

    async fn rotate_unused_head(
        &self,
        turn: &Turn<'_>,
        transaction: S::Transaction,
        presented: &SessionRow,
        head: &SessionRow,
        now: Timestamp,
    ) -> Result<Issued, SessionError> {
        tracing::info!(family_id = %head.family_id, "re-issuing an unused session head");
        let refresh_token = self.open(head, REFRESH_TOKEN_FIELD).await?;
        let tokens = match self.idp.refresh(&refresh_token).await {
            Ok(tokens) => tokens,
            Err(IdpError::InvalidGrant) => {
                return Err(self
                    .end_refused(turn, transaction, presented, now, Revoke::UnusedHead)
                    .await);
            }
            Err(error) => return Err(idp_error(error)),
        };
        self.trace
            .head_recovered(turn, head.family_id, presented.id)
            .await;
        let issued = self
            .rotate(
                transaction,
                head,
                presented.id,
                &refresh_token,
                &tokens,
                now,
            )
            .await?;
        if let Some((successor, _)) = &issued.cookie {
            self.trace
                .committed(turn, head.family_id, successor.id)
                .await;
        }
        Ok(issued)
    }

    /// Ends the presented session's family and returns the end-session URL. A cookie that a
    /// refresh would treat as reuse revokes the family too, without a URL.
    pub(crate) async fn logout(
        self: &Arc<Self>,
        credential: Option<&SessionCredential>,
    ) -> Result<Option<String>, SessionError> {
        let Some(credential) = credential else {
            return Ok(None);
        };
        let turn = self.trace.turn().await;
        let mut transaction = self
            .begin_in_turn(SessionAccess::Presented(credential.id))
            .await?;
        let row = match locked_match(&mut transaction, credential).await {
            Ok(row) => row,
            Err(SessionError::SessionExpired) => return Ok(None),
            Err(error) => return Err(error),
        };
        let now = self.clock.now();
        let left = match presented(&mut transaction, &row, now).await? {
            Presented::Current => Left::Logout,
            Presented::BeforeUnusedHead => Left::LogoutAfterLostResponse,
            Presented::Replaced { lapsed } => {
                let refresh_token = self.revoke_reused(transaction, &row, now).await?;
                self.trace
                    .left(&turn, row.family_id, row.id, Left::ReusedLogout { lapsed })
                    .await;
                self.revoke_at_idp(refresh_token).await;
                return Ok(None);
            }
        };
        let head = transaction
            .family_head(row.family_id)
            .await?
            .filter(|head| head.revoked_at.is_none());
        let refresh_token = self.token_to_revoke(head.as_ref()).await;
        let id_token = match &head {
            Some(head) => self.id_token_hint(head).await,
            None => None,
        };
        transaction.delete_family(row.family_id).await?;
        transaction.commit().await?;
        self.trace.left(&turn, row.family_id, row.id, left).await;
        if head.is_none() {
            return Ok(None);
        }
        self.revoke_at_idp(refresh_token).await;
        Ok(self
            .idp
            .end_session_url(id_token.as_ref().map(|token| token.as_str())))
    }

    /// Opens the refresh token of a family that is about to end. Its row goes first, and its data
    /// key may go with it, so the token cannot be opened afterwards.
    async fn token_to_revoke(&self, head: Option<&SessionRow>) -> Option<Zeroizing<String>> {
        match self.open(head?, REFRESH_TOKEN_FIELD).await {
            Ok(token) => Some(token),
            Err(error) => {
                tracing::warn!(error = %error, "could not decrypt refresh token for revocation");
                None
            }
        }
    }

    async fn revoke_at_idp(&self, refresh_token: Option<Zeroizing<String>>) {
        if let Some(refresh_token) = refresh_token
            && let Err(error) = self.idp.revoke(&refresh_token).await
        {
            tracing::warn!(error = %ErrorChain(&error), "IdP refresh token revocation failed");
        }
    }

    /// Reads the keys before a transaction opens, so that no transaction holds its connection while
    /// it waits for another one to read them.
    async fn load_keys(&self) -> Result<(), SessionError> {
        self.store.keys().active_keys().await?;
        Ok(())
    }

    /// Opens a token of a row that the open transaction holds, so its data key cannot go away.
    async fn open(
        &self,
        row: &SessionRow,
        field: &'static str,
    ) -> Result<Zeroizing<String>, SessionError> {
        let tokens = row
            .tokens
            .as_ref()
            .ok_or(CryptoError::MissingField(field))?;
        let keys = self.store.keys();
        let version = tokens.key_version;
        let opened_by =
            keys.keys_for(version)
                .await?
                .ok_or_else(|| ManagedKeyError::MissingKey {
                    ring: keys.ring().to_string(),
                    version,
                })?;
        Ok(crypto::open(opened_by.cipher(), row, field)?)
    }

    /// The ID token for the end-session URL. The IdP asks for confirmation without one.
    async fn id_token_hint(&self, head: &SessionRow) -> Option<Zeroizing<String>> {
        match self.open_id_token(head).await {
            Ok(token) => token,
            Err(error) => {
                tracing::warn!(error = %error, "could not decrypt ID token for the end-session URL");
                None
            }
        }
    }

    async fn open_id_token(
        &self,
        row: &SessionRow,
    ) -> Result<Option<Zeroizing<String>>, SessionError> {
        let sealed = row
            .tokens
            .as_ref()
            .and_then(|tokens| tokens.id_token.as_ref());
        match sealed {
            Some(_) => self.open(row, ID_TOKEN_FIELD).await.map(Some),
            None => Ok(None),
        }
    }

    /// Seals and inserts a row, again with the current key when the ring has deleted the cached one.
    async fn insert(
        &self,
        transaction: &mut S::Transaction,
        row: &NewRow<'_>,
    ) -> Result<(), SessionError> {
        let transaction = Mutex::new(transaction);
        self.store
            .keys()
            .store_row(async |keys| match row.seal(keys.cipher()) {
                Ok(sealed) => transaction.lock().await.insert(&sealed).await.map(Ok),
                Err(error) => Ok(Err(error)),
            })
            .await??;
        Ok(())
    }

    fn lifetimes(
        &self,
        now: Timestamp,
        absolute_expires_at: Timestamp,
        refresh_expires_in: Option<Duration>,
    ) -> Lifetimes {
        let mut idle = self.settings.idle_timeout;
        if let Some(refresh_lifetime) = refresh_expires_in {
            if refresh_lifetime < idle
                && !self.checked_refresh_lifetime.swap(true, Ordering::Relaxed)
            {
                tracing::warn!(
                    idle_timeout_seconds = idle.as_secs(),
                    refresh_expires_in_seconds = refresh_lifetime.as_secs(),
                    "browser session idle timeout exceeds the IdP refresh token lifetime"
                );
            }
            idle = idle.min(refresh_lifetime);
        }
        session_lifetimes(now, absolute_expires_at, idle)
    }
}

async fn locked_match(
    transaction: &mut impl SessionTransaction,
    credential: &SessionCredential,
) -> Result<SessionRow, SessionError> {
    let row = transaction
        .lock(credential.id)
        .await?
        .ok_or(SessionError::SessionExpired)?;
    if !credential.matches(&row.secret_hash) || row.revoked_at.is_some() {
        return Err(SessionError::SessionExpired);
    }
    Ok(row)
}

async fn presented(
    transaction: &mut impl SessionTransaction,
    row: &SessionRow,
    now: Timestamp,
) -> Result<Presented, sqlx::Error> {
    let Some(successor) = row.rotated_to else {
        return Ok(Presented::Current);
    };
    let Some(unused) = unused_head(transaction, successor).await? else {
        return Ok(Presented::Replaced { lapsed: false });
    };
    Ok(if unused.grace(now).is_some() {
        Presented::Current
    } else if unused.may_recover(now) {
        Presented::BeforeUnusedHead
    } else {
        Presented::Replaced { lapsed: true }
    })
}

/// Follows the chain from the presented row's `successor` to the head. `None` once a cookie on the
/// way was presented: the presented one is then a reuse. Rows lock from old to new only.
async fn unused_head(
    transaction: &mut impl SessionTransaction,
    successor: Uuid,
) -> Result<Option<UnusedHead>, sqlx::Error> {
    let mut next = successor;
    let mut first_created = None;
    loop {
        let Some(row) = transaction.lock(next).await? else {
            return Ok(None);
        };
        if row.revoked_at.is_some() || row.was_presented() {
            return Ok(None);
        }
        let replaced_at = *first_created.get_or_insert(row.created_at);
        match row.rotated_to {
            Some(successor) => next = successor,
            None => return Ok(Some(UnusedHead { row, replaced_at })),
        }
    }
}

/// Caps the idle window by the time left before the absolute expiry.
fn session_lifetimes(now: Timestamp, absolute_expires_at: Timestamp, idle: Duration) -> Lifetimes {
    let remaining = Duration::try_from(absolute_expires_at - now).unwrap_or(Duration::ZERO);
    let max_age = idle.min(remaining);
    Lifetimes {
        idle_expires_at: after(now, max_age),
        absolute_expires_at,
        max_age,
    }
}

/// Adds a duration, saturating at the latest representable instant.
fn after(instant: Timestamp, duration: Duration) -> Timestamp {
    SignedDuration::try_from(duration)
        .ok()
        .and_then(|delta| instant.checked_add(delta).ok())
        .unwrap_or(Timestamp::MAX)
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod service_tests;

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const YEAR_SECONDS: i64 = 365 * 24 * 60 * 60;

    proptest! {
        /// P-07: the idle expiry never passes the absolute expiry, and the
        /// cookie max-age never exceeds the configured idle timeout.
        /// Guards: baukit_auth::browser_session::service::session_lifetimes
        /// Mutant: crates/baukit-auth/src/browser_session/service.rs: `idle.min(remaining)` -> `idle`
        #[test]
        fn idle_window_stays_inside_absolute_and_idle_limits(
            now in -YEAR_SECONDS..YEAR_SECONDS,
            absolute_offset in -YEAR_SECONDS..YEAR_SECONDS,
            idle in 0..u64::try_from(2 * YEAR_SECONDS).unwrap_or(u64::MAX),
        ) {
            let now = Timestamp::from_second(1_800_000_000 + now).expect("timestamp");
            let absolute = now + SignedDuration::from_secs(absolute_offset);
            let idle = Duration::from_secs(idle);
            let lifetimes = session_lifetimes(now, absolute, idle);
            prop_assert!(lifetimes.max_age <= idle);
            prop_assert!(lifetimes.idle_expires_at <= absolute.max(now));
            prop_assert!(lifetimes.idle_expires_at >= now);
            prop_assert_eq!(lifetimes.absolute_expires_at, absolute);
        }
    }
}
