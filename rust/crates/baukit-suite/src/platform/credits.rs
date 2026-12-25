use super::{HubClient, HubError, HubRequest};
use baukit_resilience::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

/// The hub rejects amounts above the largest JSON-safe integer.
pub const MAX_CREDIT_AMOUNT: u64 = 9_007_199_254_740_991;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReservationStatus {
    Pending,
    Settled,
    Released,
    Expired,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreditReservation {
    pub id: Uuid,
    pub wallet: String,
    pub amount: u64,
    #[serde(default)]
    pub charged: Option<u64>,
    pub status: ReservationStatus,
    /// Unix seconds.
    pub expires_at: i64,
}

/// Pools, rollover, the own or free grant and extra credits.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreditGrant {
    pub available: u64,
    /// Unix seconds; `None` when the bucket is empty.
    pub expires_at: Option<i64>,
}
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreditPack {
    pub available: u64,
    /// Unix seconds.
    pub expires_at: i64,
}
/// The bucketed balance that current hubs return.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreditBalance {
    pub suite_subject: String,
    pub wallet: String,
    /// Counts `credits.changed` events for this wallet.
    pub revision: u64,
    /// The grant plus every pack: what a reserve can take now.
    pub total: u64,
    pub grant: CreditGrant,
    /// Earliest expiry first, the order a spend takes them.
    pub packs: Vec<CreditPack>,
}
impl CreditBalance {
    pub(super) fn empty(suite_subject: &str, wallet: &str) -> Self {
        Self {
            suite_subject: suite_subject.into(),
            wallet: wallet.into(),
            revision: 0,
            total: 0,
            grant: CreditGrant::default(),
            packs: Vec::new(),
        }
    }
}

/// A zero-cost action holds nothing and needs no settle or release.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CreditHold {
    Free,
    Reserved(CreditReservation),
}

/// Hub credit error codes map to these variants. Other hub failures keep their
/// `HubError`.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum CreditsError {
    #[error("credits_insufficient")]
    Insufficient,
    #[error("credits_idempotency_conflict")]
    IdempotencyConflict,
    #[error("credits_reservation_expired")]
    ReservationExpired,
    /// The idempotency key names a reservation that was already settled. The user
    /// paid `charged` for the action.
    #[error("credits_reservation_settled")]
    AlreadySettled { charged: u64 },
    /// The idempotency key names a reservation that was already released. The user
    /// paid nothing, and a new attempt needs a new key.
    #[error("credits_reservation_released")]
    AlreadyReleased,
    #[error("credits_reservation_not_found")]
    ReservationNotFound,
    #[error("credits_wallet_unknown")]
    WalletUnknown,
    #[error("credits_amount_invalid")]
    AmountInvalid,
    #[error("credits_idempotency_key_invalid")]
    IdempotencyKeyInvalid,
    #[error("platform_subject_not_found")]
    SubjectNotFound,
    #[error("account_inactive")]
    AccountInactive,
    /// `platform_credits_unavailable`, rate limiting or a transport failure. The hub
    /// may have done the work. Retry later.
    #[error("credits_unavailable")]
    Unavailable,
    /// The client sends nothing to the hub for `retry_after`, so the hub did not do
    /// this work. See [`HubError::CoolingDown`].
    #[error("credits_unavailable")]
    CoolingDown { retry_after: Duration },
    #[error(transparent)]
    Hub(HubError),
}
impl From<HubError> for CreditsError {
    fn from(error: HubError) -> Self {
        let HubError::Rejected {
            status,
            code: Some(code),
        } = &error
        else {
            return match error {
                HubError::Unavailable => Self::Unavailable,
                HubError::CoolingDown { retry_after } => Self::CoolingDown { retry_after },
                other => Self::Hub(other),
            };
        };
        match (*status, code.as_str()) {
            (409, "credits_insufficient") => Self::Insufficient,
            (409, "credits_idempotency_conflict") => Self::IdempotencyConflict,
            (409, "credits_reservation_expired") => Self::ReservationExpired,
            (404, "credits_reservation_not_found") => Self::ReservationNotFound,
            (404, "credits_wallet_unknown") => Self::WalletUnknown,
            (400, "credits_amount_invalid") => Self::AmountInvalid,
            (400, "credits_idempotency_key_invalid") => Self::IdempotencyKeyInvalid,
            (404, "platform_subject_not_found") => Self::SubjectNotFound,
            (403, "account_inactive") => Self::AccountInactive,
            _ => Self::Hub(error),
        }
    }
}

/// Spends the calling product's own wallet. Products name their credit actions
/// and keep each action's cost in product configuration, defaulting to zero.
pub trait Credits: Send + Sync + 'static {
    /// A zero amount returns `CreditHold::Free` without a ledger call. Repeating
    /// a key with the same amount returns the first reservation while it is
    /// pending, `AlreadySettled` with the charge once it was settled, and
    /// `AlreadyReleased` once it was released.
    fn reserve(
        &self,
        suite_subject: &str,
        amount: u64,
        idempotency_key: &str,
    ) -> impl Future<Output = Result<CreditHold, CreditsError>> + Send;
    /// Charges at most the reserved amount and releases the rest.
    fn settle(
        &self,
        reservation_id: Uuid,
        actual_amount: u64,
    ) -> impl Future<Output = Result<CreditReservation, CreditsError>> + Send;
    /// Gives the held amount back. A hold that expired before holds nothing, so
    /// its release succeeds with the status `Expired`.
    fn release(
        &self,
        reservation_id: Uuid,
    ) -> impl Future<Output = Result<CreditReservation, CreditsError>> + Send;
    fn balance(
        &self,
        suite_subject: &str,
    ) -> impl Future<Output = Result<CreditBalance, CreditsError>> + Send;
}

/// The credits [`super::PlatformConfig::credits`] picks: zero-cost in standalone
/// mode, the hub wallet otherwise.
#[derive(Clone)]
pub enum PlatformCredits {
    Zero(ZeroCostCredits),
    Hub(HubCredits),
}
impl Credits for PlatformCredits {
    async fn reserve(
        &self,
        suite_subject: &str,
        amount: u64,
        idempotency_key: &str,
    ) -> Result<CreditHold, CreditsError> {
        match self {
            Self::Zero(credits) => {
                credits
                    .reserve(suite_subject, amount, idempotency_key)
                    .await
            }
            Self::Hub(credits) => {
                credits
                    .reserve(suite_subject, amount, idempotency_key)
                    .await
            }
        }
    }
    async fn settle(
        &self,
        reservation_id: Uuid,
        actual_amount: u64,
    ) -> Result<CreditReservation, CreditsError> {
        match self {
            Self::Zero(credits) => credits.settle(reservation_id, actual_amount).await,
            Self::Hub(credits) => credits.settle(reservation_id, actual_amount).await,
        }
    }
    async fn release(&self, reservation_id: Uuid) -> Result<CreditReservation, CreditsError> {
        match self {
            Self::Zero(credits) => credits.release(reservation_id).await,
            Self::Hub(credits) => credits.release(reservation_id).await,
        }
    }
    async fn balance(&self, suite_subject: &str) -> Result<CreditBalance, CreditsError> {
        match self {
            Self::Zero(credits) => credits.balance(suite_subject).await,
            Self::Hub(credits) => credits.balance(suite_subject).await,
        }
    }
}

/// Standalone credits: every zero-cost action proceeds, and an action with a
/// configured cost fails with `WalletUnknown` because no hub wallet exists.
#[derive(Clone, Debug)]
pub struct ZeroCostCredits {
    product_id: String,
}
impl ZeroCostCredits {
    pub fn new(product_id: String) -> Self {
        Self { product_id }
    }
}
impl Credits for ZeroCostCredits {
    async fn reserve(
        &self,
        _suite_subject: &str,
        amount: u64,
        _idempotency_key: &str,
    ) -> Result<CreditHold, CreditsError> {
        match amount {
            0 => Ok(CreditHold::Free),
            1..=MAX_CREDIT_AMOUNT => Err(CreditsError::WalletUnknown),
            _ => Err(CreditsError::AmountInvalid),
        }
    }
    async fn settle(&self, _: Uuid, _: u64) -> Result<CreditReservation, CreditsError> {
        Err(CreditsError::ReservationNotFound)
    }
    async fn release(&self, _: Uuid) -> Result<CreditReservation, CreditsError> {
        Err(CreditsError::ReservationNotFound)
    }
    async fn balance(&self, suite_subject: &str) -> Result<CreditBalance, CreditsError> {
        Ok(CreditBalance::empty(suite_subject, &self.product_id))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReserveRequest<'a> {
    suite_subject: &'a str,
    amount: u64,
    idempotency_key: &'a str,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SettleRequest {
    actual_amount: u64,
}
fn reservation_path<'a>(id: &'a str, action: &'a str) -> [&'a str; 4] {
    ["credits", "reservations", id, action]
}

/// Hub credits through `/platform/v1/credits`. Requires the `credits:read`
/// and `credits:spend` scopes. Responses for another wallet or subject are
/// rejected as `HubError::InvalidResponse`.
pub struct HubCredits<K = SystemClock> {
    hub: Arc<HubClient<K>>,
}
impl<K> Clone for HubCredits<K> {
    fn clone(&self) -> Self {
        Self {
            hub: Arc::clone(&self.hub),
        }
    }
}
impl<K: Clock + 'static> HubCredits<K> {
    pub fn new(hub: Arc<HubClient<K>>) -> Self {
        Self { hub }
    }
    fn owned(&self, reservation: CreditReservation) -> Result<CreditReservation, CreditsError> {
        if reservation.wallet != self.hub.product_id() {
            return Err(CreditsError::Hub(HubError::InvalidResponse));
        }
        Ok(reservation)
    }
    async fn finish(
        &self,
        reservation_id: Uuid,
        request: HubRequest,
    ) -> Result<CreditReservation, CreditsError> {
        let reservation = self.hub.send_json(request).await?;
        let reservation = self.owned(reservation)?;
        if reservation.id != reservation_id {
            return Err(CreditsError::Hub(HubError::InvalidResponse));
        }
        Ok(reservation)
    }
}
impl<K: Clock + 'static> Credits for HubCredits<K> {
    async fn reserve(
        &self,
        suite_subject: &str,
        amount: u64,
        idempotency_key: &str,
    ) -> Result<CreditHold, CreditsError> {
        if amount == 0 {
            return Ok(CreditHold::Free);
        }
        if amount > MAX_CREDIT_AMOUNT {
            return Err(CreditsError::AmountInvalid);
        }
        let request = ReserveRequest {
            suite_subject,
            amount,
            idempotency_key,
        };
        let reservation = self
            .hub
            .send_json(HubRequest::idempotent(
                &["credits", "reservations"],
                &request,
            )?)
            .await?;
        let reservation = checked_reservation(self.owned(reservation)?, amount)?;
        Ok(CreditHold::Reserved(reservation))
    }
    async fn settle(
        &self,
        reservation_id: Uuid,
        actual_amount: u64,
    ) -> Result<CreditReservation, CreditsError> {
        if actual_amount > MAX_CREDIT_AMOUNT {
            return Err(CreditsError::AmountInvalid);
        }
        let reservation = self
            .finish(
                reservation_id,
                HubRequest::post(
                    &reservation_path(&reservation_id.to_string(), "settle"),
                    &SettleRequest { actual_amount },
                )?,
            )
            .await?;
        checked_settlement(reservation, actual_amount)
    }
    async fn release(&self, reservation_id: Uuid) -> Result<CreditReservation, CreditsError> {
        let reservation = self
            .finish(
                reservation_id,
                HubRequest::post_empty(&reservation_path(&reservation_id.to_string(), "release")),
            )
            .await?;
        checked_release(reservation)
    }
    async fn balance(&self, suite_subject: &str) -> Result<CreditBalance, CreditsError> {
        let balance: CreditBalance = self.hub.get_json(&["credits", suite_subject]).await?;
        if balance.wallet != self.hub.product_id() || balance.suite_subject != suite_subject {
            return Err(CreditsError::Hub(HubError::InvalidResponse));
        }
        Ok(balance)
    }
}

fn invalid_response() -> CreditsError {
    CreditsError::Hub(HubError::InvalidResponse)
}

/// A reserve answer must hold exactly `amount`, uncharged, and still be pending.
fn checked_reservation(
    reservation: CreditReservation,
    amount: u64,
) -> Result<CreditReservation, CreditsError> {
    if reservation.amount != amount {
        return Err(invalid_response());
    }
    match reservation.status {
        ReservationStatus::Pending if reservation.charged.is_none() => Ok(reservation),
        ReservationStatus::Pending => Err(invalid_response()),
        ReservationStatus::Settled => Err(reservation
            .charged
            .filter(|charged| *charged <= amount)
            .map_or_else(invalid_response, |charged| CreditsError::AlreadySettled {
                charged,
            })),
        ReservationStatus::Released if reservation.charged.is_some_and(|charged| charged > 0) => {
            Err(invalid_response())
        }
        ReservationStatus::Released => Err(CreditsError::AlreadyReleased),
        ReservationStatus::Expired => Err(CreditsError::ReservationExpired),
    }
}

/// A settle answer must be settled and charge at most the reserved and the actual amount.
fn checked_settlement(
    reservation: CreditReservation,
    actual_amount: u64,
) -> Result<CreditReservation, CreditsError> {
    let within = reservation
        .charged
        .is_some_and(|charged| charged <= reservation.amount && charged <= actual_amount);
    if reservation.status != ReservationStatus::Settled || !within {
        return Err(invalid_response());
    }
    Ok(reservation)
}

/// A release answer must hold nothing any more and charge nothing.
fn checked_release(reservation: CreditReservation) -> Result<CreditReservation, CreditsError> {
    let over = matches!(
        reservation.status,
        ReservationStatus::Released | ReservationStatus::Expired
    );
    if !over || reservation.charged.is_some_and(|charged| charged > 0) {
        return Err(invalid_response());
    }
    Ok(reservation)
}

#[cfg(test)]
#[path = "credits_tests.rs"]
mod tests;
