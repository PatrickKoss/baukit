use std::{future::Future, time::Duration};

use uuid::Uuid;

use super::grant::TokensDigest;

/// A failure of the renewal store. The write may have happened.
#[derive(Debug, thiserror::Error)]
#[error("renewal store failed: {0}")]
pub struct RenewalStoreError(pub String);

/// One renewal and the connection it is for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RenewalClaim {
    /// The owner of the connection.
    pub owner_id: Uuid,
    /// The connection, the scope of its credentials in the vault.
    pub scope_id: Uuid,
    /// Random id of this renewal.
    pub claim_id: Uuid,
}

/// Requests that did not lead to new tokens so far.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EarlierRequests {
    /// The tokens they were made with.
    pub tokens: TokensDigest,
    /// How many there were.
    pub attempts: u32,
    /// What is left of the pause before the next one.
    pub wait: Duration,
    /// The provider refused these tokens for good.
    pub refused: bool,
}

/// Answer to [`RenewalStore::claim`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClaimOutcome {
    /// This renewal has the connection until its lease ends.
    Claimed(Option<EarlierRequests>),
    /// Another renewal has it.
    Busy,
    /// The owner does not exist any more.
    OwnerGone,
}

/// A request that is about to go to the provider.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RenewalRequest {
    /// The tokens it is made with.
    pub tokens: TokensDigest,
    /// 1 for the first request with these tokens.
    pub attempt: u32,
    /// The pause until the next request with these tokens, unless this one leads to new ones.
    pub pause: Duration,
    /// How long the renewal keeps the connection from now on.
    pub lease: Duration,
}

/// How a renewal leaves the connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenewalEnd {
    /// The vault holds newer tokens or none. The row goes away.
    Forget,
    /// The provider refused the tokens for good. Every later claim says so until the tokens change.
    Refused,
    /// The next request waits at least this long from now, and at least its pause.
    Wait(Duration),
}

/// Holds one claim for each connection, and what the next renewal has to know after a restart.
///
/// Leases and pauses count on the clock of the store, so the clocks of the instances do not matter.
/// Every method can be repeated with the same arguments after an error.
pub trait RenewalStore: Send + Sync + 'static {
    /// Claims the connection, unless another claim still runs. A claim whose lease ended counts as
    /// abandoned.
    ///
    /// A repeat with the same `claim_id` gives the same answer again and never shortens the lease.
    fn claim(
        &self,
        claim: &RenewalClaim,
        lease: Duration,
    ) -> impl Future<Output = Result<ClaimOutcome, RenewalStoreError>> + Send;

    /// Records a request before it goes out, and extends the lease.
    ///
    /// `false` means that the claim is gone, so no request may go out. The record stays when the
    /// process is killed, so the pause holds for the next one too.
    fn record_request(
        &self,
        claim: &RenewalClaim,
        request: &RenewalRequest,
    ) -> impl Future<Output = Result<bool, RenewalStoreError>> + Send;

    /// Ends the claim. A claim that is gone changes nothing.
    fn end(
        &self,
        claim: &RenewalClaim,
        end: RenewalEnd,
    ) -> impl Future<Output = Result<(), RenewalStoreError>> + Send;

    /// Deletes the row of a removed connection, unless a claim still runs. Its renewal finds no
    /// credentials and deletes the row itself. The claim has to stay, because a provider may give the
    /// same refresh token to an owner who connects again at once.
    fn forget(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
    ) -> impl Future<Output = Result<(), RenewalStoreError>> + Send;
}
