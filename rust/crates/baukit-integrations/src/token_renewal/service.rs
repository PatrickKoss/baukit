//! The renewal itself.

use std::{future::Future, sync::Arc, time::Duration};

use baukit_core::clock::{Clock as _, SystemClock};
use baukit_credential_vault::{
    CredentialSecrets, CredentialVaultError, Replacement, StoredCredentials,
    VersionedCredentialVault,
};
use tokio::time::{Instant, sleep, timeout};
use tokio_util::task::TaskTracker;
use tracing::Instrument as _;
use uuid::Uuid;

use super::{
    answer::{ProviderTokens, RenewalFailure},
    error::RenewalError,
    grant::{self, Granted, TokensDigest},
    metrics::{self, Outcome},
    store::{
        ClaimOutcome, EarlierRequests, RenewalClaim, RenewalEnd, RenewalRequest, RenewalStore,
        RenewalStoreError,
    },
};

/// Covers the reads between the claim and the request. It is short, because nothing is lost when a
/// process dies here.
const CLAIM_LEASE: Duration = Duration::from_secs(30);
/// Covers the request and the repeated store. The renewal gives up [`LEASE_MARGIN`] earlier, so no
/// other one can claim the connection while this one still stores.
const REQUEST_LEASE: Duration = Duration::from_secs(3 * 60);
const LEASE_MARGIN: Duration = Duration::from_secs(20);
const REQUEST_LIMIT: Duration = Duration::from_secs(20);
/// A database step that hangs is given up and repeated.
const STEP_LIMIT: Duration = Duration::from_secs(5);
const STEP_ATTEMPTS: u32 = 3;
const FIRST_REPEAT: Duration = Duration::from_millis(100);
const LAST_REPEAT: Duration = Duration::from_secs(5);
/// How long a caller waits for the renewal of another one.
const WAIT_FOR_OTHER: Duration = Duration::from_secs(15);
const LOOK_AGAIN: Duration = Duration::from_millis(250);
const FIRST_PAUSE: Duration = Duration::from_secs(30);
const LAST_PAUSE: Duration = Duration::from_secs(60 * 60);
/// A longer `Retry-After` counts as this one.
const LONGEST_RETRY_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// The product's side of a renewal: one request to the token endpoint of a provider.
pub trait TokenProvider: Send + Sync + 'static {
    /// Sends `refresh_token` to the token endpoint once and reads the answer, for example with
    /// [`read_token_answer`](super::read_token_answer).
    ///
    /// Do not repeat the request here, and turn off retries of the HTTP client for it. The renewal
    /// gives up after 20 seconds. Report a request that surely did not reach the provider as
    /// [`RenewalFailure::TryLater`] and one without an answer as [`RenewalFailure::AnswerLost`].
    fn renew(
        &self,
        refresh_token: &str,
    ) -> impl Future<Output = Result<ProviderTokens, RenewalFailure>> + Send;
}

struct Parts<V, S, P> {
    vault: V,
    store: S,
    provider: P,
    running: TaskTracker,
}

/// Gives out the tokens of the connections of one provider and renews them.
///
/// Clones share the running renewals. Build one per provider and process.
pub struct TokenRenewals<V, S, P>(Arc<Parts<V, S, P>>);

impl<V, S, P> Clone for TokenRenewals<V, S, P> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

/// The renewals of this process that still run.
#[derive(Clone, Debug)]
pub struct PendingRenewals(TaskTracker);

impl PendingRenewals {
    /// Stops new renewals and waits until each running one has stored its tokens or given up, which
    /// can take 3 minutes while the database is away.
    ///
    /// Await it when the process stops, after the handlers ended and before the pool closes, within
    /// the time that is left for the shutdown.
    pub async fn stored(self) {
        self.0.close();
        self.0.wait().await;
    }
}

enum Attempt {
    Tokens(CredentialSecrets),
    Busy,
}

/// How a claimed renewal ends: in the store, and for the caller.
struct Ended {
    end: RenewalEnd,
    result: Result<Attempt, RenewalError>,
}

impl Ended {
    fn found(secrets: CredentialSecrets) -> Self {
        Self {
            end: RenewalEnd::Forget,
            result: Ok(Attempt::Tokens(secrets)),
        }
    }

    const fn failed(end: RenewalEnd, error: RenewalError) -> Self {
        Self {
            end,
            result: Err(error),
        }
    }

    const fn unchanged(error: RenewalError) -> Self {
        Self::failed(RenewalEnd::Wait(Duration::ZERO), error)
    }

    fn unread(error: CredentialVaultError) -> Self {
        match error {
            CredentialVaultError::NotFound => {
                Self::failed(RenewalEnd::Forget, RenewalError::Disconnected)
            }
            error => Self::unchanged(error.into()),
        }
    }
}

/// What became of new tokens.
enum Stored {
    Ours(CredentialSecrets),
    Newer(CredentialSecrets),
    Disconnected,
    GivenUp,
}

fn pause_after(attempt: u32) -> Duration {
    let doublings = attempt.saturating_sub(1).min(u32::BITS - 1);
    FIRST_PAUSE.saturating_mul(1 << doublings).min(LAST_PAUSE)
}

fn storage(error: impl std::fmt::Display) -> CredentialVaultError {
    CredentialVaultError::Storage(error.to_string())
}

/// Repeats a step of the store, whose methods allow it. After an error the step may have happened,
/// and only the answer to the repeat tells.
async fn confirmed<T, F>(step: impl Fn() -> F) -> Result<T, RenewalStoreError>
where
    F: Future<Output = Result<T, RenewalStoreError>>,
{
    let mut attempt = 1;
    loop {
        let result = timeout(STEP_LIMIT, step())
            .await
            .unwrap_or_else(|elapsed| Err(RenewalStoreError(elapsed.to_string())));
        match result {
            Err(_) if attempt < STEP_ATTEMPTS => {
                sleep(FIRST_REPEAT.saturating_mul(attempt)).await;
                attempt += 1;
            }
            result => return result,
        }
    }
}

impl<V, S, P> TokenRenewals<V, S, P>
where
    V: VersionedCredentialVault,
    S: RenewalStore,
    P: TokenProvider,
{
    /// Renews tokens in `vault` with `provider`. `store` holds the claims of all instances.
    #[must_use]
    pub fn new(vault: V, store: S, provider: P) -> Self {
        metrics::describe();
        Self(Arc::new(Parts {
            vault,
            store,
            provider,
            running: TaskTracker::new(),
        }))
    }

    /// The renewals to wait for at shutdown.
    #[must_use]
    pub fn pending(&self) -> PendingRenewals {
        PendingRenewals(self.0.running.clone())
    }

    /// The secrets of a connection with an access token for the next call.
    ///
    /// It renews first when the access token ends soon. If that fails for now and the old access
    /// token is still valid, it returns the old one.
    ///
    /// # Errors
    ///
    /// The [`RenewalError`] of the renewal, or of the vault.
    pub async fn current(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
    ) -> Result<CredentialSecrets, RenewalError> {
        let stored = self.load(owner_id, scope_id).await?;
        if !grant::is_due(&stored, SystemClock.now()) {
            return Ok(stored);
        }
        let patience = match grant::is_valid(&stored, SystemClock.now()) {
            true => Duration::ZERO,
            false => WAIT_FOR_OTHER,
        };
        match self.renew(owner_id, scope_id, &stored, patience).await {
            Err(error)
                if !matches!(
                    error,
                    RenewalError::NeedsReconnect | RenewalError::Disconnected
                ) && grant::is_valid(&stored, SystemClock.now()) =>
            {
                Ok(stored)
            }
            result => result,
        }
    }

    /// New secrets after the provider refused the access token of `refused` with 401.
    ///
    /// When the vault holds newer tokens already, it returns those. Call it once for a request. If the
    /// provider refuses the new access token as well, the cause is not its age.
    ///
    /// # Errors
    ///
    /// The [`RenewalError`] of the renewal, or of the vault.
    pub async fn renew_refused(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
        refused: &CredentialSecrets,
    ) -> Result<CredentialSecrets, RenewalError> {
        self.renew(owner_id, scope_id, refused, WAIT_FOR_OTHER)
            .await
    }

    /// Removes the connection. A renewal that runs does not bring it back.
    ///
    /// A connection that is already gone is no error, so a repeat after an error is safe.
    ///
    /// # Errors
    ///
    /// [`RenewalError::Vault`] and [`RenewalError::Store`].
    pub async fn disconnect(&self, owner_id: Uuid, scope_id: Uuid) -> Result<(), RenewalError> {
        match self.0.vault.delete(owner_id, scope_id).await {
            Ok(()) | Err(CredentialVaultError::NotFound) => {}
            Err(error) => return Err(error.into()),
        }
        self.0.store.forget(owner_id, scope_id).await?;
        Ok(())
    }

    async fn load(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
    ) -> Result<CredentialSecrets, RenewalError> {
        match self.0.vault.load(owner_id, scope_id).await {
            Err(CredentialVaultError::NotFound) => Err(RenewalError::Disconnected),
            result => Ok(result?),
        }
    }

    async fn renew(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
        seen: &CredentialSecrets,
        patience: Duration,
    ) -> Result<CredentialSecrets, RenewalError> {
        let seen = TokensDigest::of(seen);
        let until = Instant::now() + patience;
        loop {
            if let Attempt::Tokens(secrets) = self.start(owner_id, scope_id, seen).await? {
                return Ok(secrets);
            }
            if Instant::now() >= until {
                return Err(RenewalError::InProgress);
            }
            sleep(LOOK_AGAIN).await;
            let stored = self.load(owner_id, scope_id).await?;
            if TokensDigest::of(&stored) != seen {
                return Ok(stored);
            }
        }
    }

    /// Runs one attempt in a task that outlives the caller.
    async fn start(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
        seen: TokensDigest,
    ) -> Result<Attempt, RenewalError> {
        let counted = self.0.running.token();
        if self.0.running.is_closed() {
            return Err(RenewalError::ShuttingDown);
        }
        let parts = Arc::clone(&self.0);
        let claim = RenewalClaim {
            owner_id,
            scope_id,
            claim_id: Uuid::new_v4(),
        };
        let attempt = tokio::spawn(
            async move {
                let _counted = counted;
                parts.attempt(&claim, seen).await
            }
            .in_current_span(),
        );
        attempt.await.unwrap_or_else(|error| {
            tracing::error!(%error, "the task of a token renewal ended early");
            Err(RenewalStoreError("the renewal ended early".into()).into())
        })
    }
}

impl<V, S, P> Parts<V, S, P>
where
    V: VersionedCredentialVault,
    S: RenewalStore,
    P: TokenProvider,
{
    async fn attempt(
        &self,
        claim: &RenewalClaim,
        seen: TokensDigest,
    ) -> Result<Attempt, RenewalError> {
        let earlier = match confirmed(|| self.store.claim(claim, CLAIM_LEASE)).await? {
            ClaimOutcome::Claimed(earlier) => earlier,
            ClaimOutcome::Busy => return Ok(Attempt::Busy),
            ClaimOutcome::OwnerGone => return Err(RenewalError::Disconnected),
        };
        let Ended { end, result } = self.renew_claimed(claim, seen, earlier).await;
        if let Err(error) = confirmed(|| self.store.end(claim, end)).await {
            tracing::warn!(%error, "the claim of a token renewal stays until its lease ends");
        }
        result
    }

    async fn renew_claimed(
        &self,
        claim: &RenewalClaim,
        seen: TokensDigest,
        earlier: Option<EarlierRequests>,
    ) -> Ended {
        let stored = match self.read(claim).await {
            Ok(stored) => stored,
            Err(error) => return Ended::unread(error),
        };
        let tokens = TokensDigest::of(&stored.secrets);
        if tokens != seen {
            return Ended::found(stored.secrets);
        }
        let earlier = earlier.filter(|earlier| earlier.tokens == tokens);
        if earlier.is_some_and(|earlier| earlier.refused) {
            return Ended::failed(RenewalEnd::Refused, RenewalError::NeedsReconnect);
        }
        if let Some(EarlierRequests { wait, .. }) = earlier
            && !wait.is_zero()
        {
            return Ended::unchanged(RenewalError::TryLater { retry_after: wait });
        }
        let attempt = earlier
            .map_or(0, |earlier| earlier.attempts)
            .saturating_add(1);
        self.request(claim, stored, tokens, attempt).await
    }

    async fn request(
        &self,
        claim: &RenewalClaim,
        stored: StoredCredentials,
        tokens: TokensDigest,
        attempt: u32,
    ) -> Ended {
        let Some(refresh_token) = grant::refresh_token(&stored.secrets) else {
            return Ended::failed(RenewalEnd::Forget, RenewalError::NeedsReconnect);
        };
        let request = RenewalRequest {
            tokens,
            attempt,
            pause: pause_after(attempt),
            lease: REQUEST_LEASE,
        };
        let store_until = Instant::now() + REQUEST_LEASE - LEASE_MARGIN;
        match confirmed(|| self.store.record_request(claim, &request)).await {
            Ok(true) => {}
            Ok(false) => {
                return Ended {
                    end: RenewalEnd::Forget,
                    result: Ok(Attempt::Busy),
                };
            }
            Err(error) => return Ended::unchanged(error.into()),
        }
        let answer = timeout(REQUEST_LIMIT, self.provider.renew(refresh_token))
            .await
            .unwrap_or(Err(RenewalFailure::AnswerLost));
        match answer {
            Ok(new) => {
                let new = Granted::at(SystemClock.now(), new);
                let result = self.keep(claim, stored, tokens, &new, store_until).await;
                stored_end(result, &request)
            }
            Err(RenewalFailure::Refused) => self.refused(claim, &request).await,
            Err(failure) => failed_end(failure, &request),
        }
    }

    /// The provider may have refused old tokens while the owner connected again.
    async fn refused(&self, claim: &RenewalClaim, request: &RenewalRequest) -> Ended {
        match self.read(claim).await {
            Ok(stored) if TokensDigest::of(&stored.secrets) != request.tokens => {
                metrics::observe(Outcome::Superseded, request.attempt);
                Ended::found(stored.secrets)
            }
            Err(CredentialVaultError::NotFound) => {
                metrics::observe(Outcome::Disconnected, request.attempt);
                Ended::unread(CredentialVaultError::NotFound)
            }
            Ok(_) | Err(_) => {
                metrics::observe(Outcome::Refused, request.attempt);
                Ended::failed(RenewalEnd::Refused, RenewalError::NeedsReconnect)
            }
        }
    }

    async fn read(&self, claim: &RenewalClaim) -> Result<StoredCredentials, CredentialVaultError> {
        timeout(
            STEP_LIMIT,
            self.vault.load_version(claim.owner_id, claim.scope_id),
        )
        .await
        .unwrap_or_else(|elapsed| Err(storage(elapsed)))
    }

    /// Stores the new tokens and repeats that until `until`. The provider is not asked again.
    async fn keep(
        &self,
        claim: &RenewalClaim,
        mut stored: StoredCredentials,
        replaced: TokensDigest,
        new: &Granted,
        until: Instant,
    ) -> Stored {
        let mut repeat = FIRST_REPEAT;
        loop {
            match self.replace(claim, &stored, replaced, new).await {
                Ok(Step::Done(result)) => return result,
                Ok(Step::SealedAgain(current)) => stored = current,
                Err(error) => {
                    tracing::warn!(%error, "new provider tokens are not stored yet");
                }
            }
            if Instant::now() + repeat + STEP_LIMIT * 2 >= until {
                return Stored::GivenUp;
            }
            sleep(repeat).await;
            repeat = (repeat * 2).min(LAST_REPEAT);
        }
    }

    async fn replace(
        &self,
        claim: &RenewalClaim,
        stored: &StoredCredentials,
        replaced: TokensDigest,
        new: &Granted,
    ) -> Result<Step, CredentialVaultError> {
        let secrets = new.onto(&stored.secrets)?;
        let replacement = timeout(
            STEP_LIMIT,
            self.vault
                .replace_version(claim.owner_id, claim.scope_id, stored.version, &secrets),
        )
        .await
        .unwrap_or_else(|elapsed| Err(storage(elapsed)))?;
        if let Replacement::Replaced(_) = replacement {
            return Ok(Step::Done(Stored::Ours(secrets)));
        }
        let current = match self.read(claim).await {
            Err(CredentialVaultError::NotFound) => return Ok(Step::Done(Stored::Disconnected)),
            current => current?,
        };
        let tokens = TokensDigest::of(&current.secrets);
        Ok(if tokens == TokensDigest::of(&secrets) {
            Step::Done(Stored::Ours(current.secrets))
        } else if tokens == replaced {
            Step::SealedAgain(current)
        } else {
            Step::Done(Stored::Newer(current.secrets))
        })
    }
}

enum Step {
    Done(Stored),
    /// The row has another version and the tokens that were read.
    SealedAgain(StoredCredentials),
}

fn stored_end(stored: Stored, request: &RenewalRequest) -> Ended {
    let (outcome, ended) = match stored {
        Stored::Ours(secrets) => (Outcome::Renewed, Ended::found(secrets)),
        Stored::Newer(secrets) => (Outcome::Superseded, Ended::found(secrets)),
        Stored::Disconnected => (
            Outcome::Disconnected,
            Ended::unread(CredentialVaultError::NotFound),
        ),
        Stored::GivenUp => (
            Outcome::NotStored,
            Ended::unchanged(RenewalError::TryLater {
                retry_after: request.pause,
            }),
        ),
    };
    metrics::observe(outcome, request.attempt);
    ended
}

fn failed_end(failure: RenewalFailure, request: &RenewalRequest) -> Ended {
    let asked = match failure {
        RenewalFailure::TryLater { retry_after } => retry_after.unwrap_or_default(),
        _ => Duration::ZERO,
    }
    .min(LONGEST_RETRY_AFTER);
    let retry_after = asked.max(request.pause);
    let later = RenewalError::TryLater { retry_after };
    let (outcome, error) = match failure {
        RenewalFailure::Refused => (Outcome::Refused, RenewalError::NeedsReconnect),
        RenewalFailure::TryLater { .. } => (Outcome::TryLater, later),
        RenewalFailure::AnswerLost => (Outcome::AnswerLost, later),
        RenewalFailure::Unreadable => (Outcome::Unreadable, later),
        RenewalFailure::Misconfigured => (
            Outcome::Misconfigured,
            RenewalError::Misconfigured { retry_after },
        ),
    };
    metrics::observe(outcome, request.attempt);
    Ended::failed(RenewalEnd::Wait(asked), error)
}
