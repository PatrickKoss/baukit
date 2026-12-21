//! In-memory registry, claim, and pending receipt stores for tests, behind the `test-support` feature.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    num::NonZeroU32,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use jiff::{Timestamp, civil::Date};
use uuid::Uuid;

use crate::{
    ClaimToken, DEFAULT_DEVICES_PER_OWNER, DeliveryClaim, DeliveryClaimStore, DeviceInstallSecret,
    DeviceRegistration, DeviceRegistry, DeviceToken, PendingReceipt, PendingReceiptStore,
    PushStoreError, PushTicketId, RegisteredDevice, RegistrationOutcome, TakeoverDecision,
    install_secret::digests_match, takeover_decision,
};

/// [`DeviceRegistry`] held in memory with the same cap, move, install secret, and
/// eviction rules as the PostgreSQL adapter.
///
/// Clones share one set of devices, so a clone handed to a service under test
/// still shows what that service registered.
#[derive(Clone, Debug)]
pub struct MemoryDeviceRegistry {
    devices: Arc<Mutex<HashMap<DeviceToken, RegisteredDevice>>>,
    secrets: Arc<Mutex<HashMap<DeviceToken, Vec<u8>>>>,
    devices_per_owner: NonZeroU32,
}

impl Default for MemoryDeviceRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryDeviceRegistry {
    /// Creates an empty registry that keeps [`DEFAULT_DEVICES_PER_OWNER`] devices per owner.
    #[must_use]
    pub fn new() -> Self {
        Self {
            devices: Arc::default(),
            secrets: Arc::default(),
            devices_per_owner: DEFAULT_DEVICES_PER_OWNER,
        }
    }

    /// Sets how many devices each owner keeps before the oldest are evicted.
    #[must_use]
    pub const fn with_devices_per_owner(mut self, maximum: NonZeroU32) -> Self {
        self.devices_per_owner = maximum;
        self
    }

    fn devices(&self) -> MutexGuard<'_, HashMap<DeviceToken, RegisteredDevice>> {
        self.devices.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn register_device(
        &self,
        previous: Option<DeviceToken>,
        registration: DeviceRegistration,
    ) -> Result<RegistrationOutcome, PushStoreError> {
        let mut devices = self.devices();
        let mut secrets = self.secrets.lock().unwrap_or_else(PoisonError::into_inner);
        let digest = registration.secret_digest();
        let stored = devices.get(&registration.token).map(|device| {
            (
                device.owner_id,
                secrets.get(&registration.token).map(Vec::as_slice),
            )
        });
        let decision = takeover_decision(stored, registration.owner_id, digest.as_deref());
        if decision == TakeoverDecision::Refuse {
            return Err(PushStoreError::TokenHeldByAnotherOwner);
        }
        let kept_secret = match (digest, decision) {
            (Some(digest), _) => Some(digest),
            (None, TakeoverDecision::Keep) if stored.is_some() => {
                secrets.get(&registration.token).cloned()
            }
            (None, _) => None,
        };
        if let Some(previous) = previous.filter(|previous| *previous != registration.token)
            && devices
                .get(&previous)
                .is_some_and(|device| device.owner_id == registration.owner_id)
        {
            devices.remove(&previous);
        }
        let device = merge(devices.get(&registration.token), registration);
        let owner_id = device.owner_id;
        let kept = device.token.clone();
        match kept_secret {
            Some(secret) => secrets.insert(kept.clone(), secret),
            None => secrets.remove(&kept),
        };
        devices.insert(kept.clone(), device);
        let evicted = evict_over_cap(&mut devices, owner_id, &kept, self.devices_per_owner);
        Ok(RegistrationOutcome { evicted })
    }
}

fn merge(
    existing: Option<&RegisteredDevice>,
    registration: DeviceRegistration,
) -> RegisteredDevice {
    let same_owner = existing.filter(|device| device.owner_id == registration.owner_id);
    RegisteredDevice {
        owner_id: registration.owner_id,
        token: registration.token,
        platform: registration.platform,
        time_zone: registration.time_zone,
        created_at: same_owner.map_or(registration.registered_at, |device| device.created_at),
        last_registered_at: same_owner.map_or(registration.registered_at, |device| {
            device.last_registered_at.max(registration.registered_at)
        }),
    }
}

fn evict_over_cap(
    devices: &mut HashMap<DeviceToken, RegisteredDevice>,
    owner_id: Uuid,
    kept: &DeviceToken,
    devices_per_owner: NonZeroU32,
) -> u64 {
    let mut others = devices
        .values()
        .filter(|device| device.owner_id == owner_id && device.token != *kept)
        .collect::<Vec<_>>();
    others.sort_by_key(|device| Reverse(recency(device)));
    let others_kept = usize::try_from(devices_per_owner.get() - 1).unwrap_or(usize::MAX);
    let evicted = others
        .into_iter()
        .skip(others_kept)
        .map(|device| device.token.clone())
        .collect::<Vec<_>>();
    for token in &evicted {
        devices.remove(token);
    }
    u64::try_from(evicted.len()).unwrap_or(u64::MAX)
}

fn recency(device: &RegisteredDevice) -> (Timestamp, Timestamp, &DeviceToken) {
    (device.last_registered_at, device.created_at, &device.token)
}

fn count(removed: usize) -> u64 {
    u64::try_from(removed).unwrap_or(u64::MAX)
}

impl DeviceRegistry for MemoryDeviceRegistry {
    fn register(
        &self,
        registration: DeviceRegistration,
    ) -> impl Future<Output = Result<RegistrationOutcome, PushStoreError>> + Send {
        std::future::ready(self.register_device(None, registration))
    }

    fn rotate(
        &self,
        previous: DeviceToken,
        registration: DeviceRegistration,
    ) -> impl Future<Output = Result<RegistrationOutcome, PushStoreError>> + Send {
        std::future::ready(self.register_device(Some(previous), registration))
    }

    fn unregister(
        &self,
        owner_id: Uuid,
        token: DeviceToken,
    ) -> impl Future<Output = Result<bool, PushStoreError>> + Send {
        let mut devices = self.devices();
        let owned = devices
            .get(&token)
            .is_some_and(|device| device.owner_id == owner_id);
        if owned {
            devices.remove(&token);
        }
        std::future::ready(Ok(owned))
    }

    fn unregister_installation(
        &self,
        token: DeviceToken,
        secret: DeviceInstallSecret,
    ) -> impl Future<Output = Result<bool, PushStoreError>> + Send {
        let mut devices = self.devices();
        let secrets = self.secrets.lock().unwrap_or_else(PoisonError::into_inner);
        let proven = secrets
            .get(&token)
            .is_some_and(|stored| digests_match(stored, &secret.digest()));
        let removed = proven && devices.remove(&token).is_some();
        std::future::ready(Ok(removed))
    }

    fn list_for_owner(
        &self,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<Vec<RegisteredDevice>, PushStoreError>> + Send {
        let mut owned = self
            .devices()
            .values()
            .filter(|device| device.owner_id == owner_id)
            .cloned()
            .collect::<Vec<_>>();
        owned.sort_by(|left, right| recency(right).cmp(&recency(left)));
        std::future::ready(Ok(owned))
    }

    fn invalidate(
        &self,
        tokens: Vec<DeviceToken>,
        sent_at: Timestamp,
    ) -> impl Future<Output = Result<u64, PushStoreError>> + Send {
        let dead = tokens.into_iter().collect::<HashSet<_>>();
        let mut devices = self.devices();
        let before = devices.len();
        devices.retain(|token, device| {
            !(dead.contains(token) && device.last_registered_at <= sent_at)
        });
        let removed = count(before - devices.len());
        std::future::ready(Ok(removed))
    }

    fn erase_owner(
        &self,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<u64, PushStoreError>> + Send {
        let mut devices = self.devices();
        let before = devices.len();
        devices.retain(|_, device| device.owner_id != owner_id);
        let removed = count(before - devices.len());
        std::future::ready(Ok(removed))
    }
}

/// [`DeliveryClaimStore`] held in memory. Clones share one set of claims.
#[derive(Clone, Debug, Default)]
pub struct MemoryDeliveryClaimStore {
    claims: Arc<Mutex<HashMap<DeliveryClaim, ClaimToken>>>,
    registry: Option<MemoryDeviceRegistry>,
}

impl MemoryDeliveryClaimStore {
    /// Creates a store with no claims that lets every owner claim.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Lets only owners with a device in `registry` claim, as the PostgreSQL store does after its
    /// own `with_device_check`.
    #[must_use]
    pub fn with_device_check(mut self, registry: MemoryDeviceRegistry) -> Self {
        self.registry = Some(registry);
        self
    }

    /// Returns whether the claim is currently held.
    #[must_use]
    pub fn is_claimed(&self, claim: &DeliveryClaim) -> bool {
        self.claims().contains_key(claim)
    }

    /// Deletes every claim of one owner and returns how many went, as
    /// `erase_owner_delivery_claims` does in PostgreSQL.
    pub fn erase_owner(&self, owner_id: Uuid) -> u64 {
        let mut claims = self.claims();
        let before = claims.len();
        claims.retain(|claim, _| claim.owner_id != owner_id);
        count(before - claims.len())
    }

    fn claims(&self) -> MutexGuard<'_, HashMap<DeliveryClaim, ClaimToken>> {
        self.claims.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl DeliveryClaimStore for MemoryDeliveryClaimStore {
    fn claim(
        &self,
        claim: DeliveryClaim,
        _claimed_at: Timestamp,
    ) -> impl Future<Output = Result<Option<ClaimToken>, PushStoreError>> + Send {
        let devices = self.registry.as_ref().map(MemoryDeviceRegistry::devices);
        let may_claim = devices.as_ref().is_none_or(|devices| {
            devices
                .values()
                .any(|device| device.owner_id == claim.owner_id)
        });
        let mut claims = self.claims();
        let token = (may_claim && !claims.contains_key(&claim)).then(ClaimToken::new);
        if let Some(token) = token {
            claims.insert(claim, token);
        }
        std::future::ready(Ok(token))
    }

    fn release(
        &self,
        claim: DeliveryClaim,
        token: ClaimToken,
    ) -> impl Future<Output = Result<bool, PushStoreError>> + Send {
        let mut claims = self.claims();
        let held = claims.get(&claim) == Some(&token);
        if held {
            claims.remove(&claim);
        }
        std::future::ready(Ok(held))
    }

    fn purge(
        &self,
        before: Date,
        limit: NonZeroU32,
    ) -> impl Future<Output = Result<u64, PushStoreError>> + Send {
        let mut claims = self.claims();
        let mut expired = claims
            .keys()
            .filter(|claim| claim.local_date < before)
            .map(|claim| (claim.local_date, claim.owner_id, claim.kind.clone()))
            .collect::<Vec<_>>();
        expired.sort();
        let removed = expired
            .into_iter()
            .take(limit_len(limit))
            .filter(|(local_date, owner_id, kind)| {
                claims
                    .remove(&DeliveryClaim::new(*owner_id, *local_date, kind.clone()))
                    .is_some()
            })
            .count();
        std::future::ready(Ok(count(removed)))
    }
}

#[derive(Clone, Debug)]
struct DueReceipt {
    receipt: PendingReceipt,
    due_at: Timestamp,
}

/// [`PendingReceiptStore`] held in memory with the PostgreSQL adapter's
/// ordering. Clones share one set of tickets.
///
/// `tests/adapter_vs_fake.rs` holds it equal to PostgreSQL. Tickets are ordered by Rust
/// string order here and by the database collation there, so that test compares a due
/// batch as a set and uses ASCII tickets.
#[derive(Clone, Debug, Default)]
pub struct MemoryPendingReceiptStore {
    receipts: Arc<Mutex<HashMap<PushTicketId, DueReceipt>>>,
    registry: Option<MemoryDeviceRegistry>,
}

impl MemoryPendingReceiptStore {
    /// Creates a store with no tickets that records them for every owner.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records only tickets whose token `registry` holds for the owner, as the
    /// PostgreSQL adapter does.
    #[must_use]
    pub fn with_registry(mut self, registry: MemoryDeviceRegistry) -> Self {
        self.registry = Some(registry);
        self
    }

    /// Returns every recorded ticket, ordered by ticket ID.
    #[must_use]
    pub fn pending(&self) -> Vec<PendingReceipt> {
        let mut pending = self
            .receipts()
            .values()
            .map(|due| due.receipt.clone())
            .collect::<Vec<_>>();
        pending.sort_by(|left, right| left.ticket.cmp(&right.ticket));
        pending
    }

    fn receipts(&self) -> MutexGuard<'_, HashMap<PushTicketId, DueReceipt>> {
        self.receipts.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn limit_len(limit: NonZeroU32) -> usize {
    usize::try_from(limit.get()).unwrap_or(usize::MAX)
}

impl PendingReceiptStore for MemoryPendingReceiptStore {
    fn record(
        &self,
        receipts: Vec<PendingReceipt>,
        due_at: Timestamp,
    ) -> impl Future<Output = Result<u64, PushStoreError>> + Send {
        let devices = self.registry.as_ref().map(MemoryDeviceRegistry::devices);
        let is_registered = |receipt: &PendingReceipt| {
            devices.as_ref().is_none_or(|devices| {
                devices
                    .get(&receipt.token)
                    .is_some_and(|device| device.owner_id == receipt.owner_id)
            })
        };
        let mut stored = self.receipts();
        let before = stored.len();
        for receipt in receipts.into_iter().filter(is_registered) {
            stored
                .entry(receipt.ticket.clone())
                .or_insert(DueReceipt { receipt, due_at });
        }
        let recorded = count(stored.len() - before);
        std::future::ready(Ok(recorded))
    }

    fn take_due(
        &self,
        now: Timestamp,
        retry_at: Timestamp,
        limit: NonZeroU32,
    ) -> impl Future<Output = Result<Vec<PendingReceipt>, PushStoreError>> + Send {
        let mut stored = self.receipts();
        let mut due = stored
            .values()
            .filter(|due| due.due_at <= now)
            .map(|due| (due.due_at, due.receipt.ticket.clone()))
            .collect::<Vec<_>>();
        due.sort();
        let mut taken = Vec::new();
        for (_, ticket) in due.into_iter().take(limit_len(limit)) {
            if let Some(due) = stored.get_mut(&ticket) {
                due.due_at = retry_at;
                taken.push(due.receipt.clone());
            }
        }
        std::future::ready(Ok(taken))
    }

    fn delete(
        &self,
        tickets: Vec<PushTicketId>,
    ) -> impl Future<Output = Result<u64, PushStoreError>> + Send {
        let mut stored = self.receipts();
        let removed = tickets
            .iter()
            .filter(|ticket| stored.remove(*ticket).is_some())
            .count();
        std::future::ready(Ok(count(removed)))
    }

    fn purge(
        &self,
        sent_before: Timestamp,
        limit: NonZeroU32,
    ) -> impl Future<Output = Result<u64, PushStoreError>> + Send {
        let mut stored = self.receipts();
        let mut expired = stored
            .values()
            .filter(|due| due.receipt.sent_at < sent_before)
            .map(|due| (due.receipt.sent_at, due.receipt.ticket.clone()))
            .collect::<Vec<_>>();
        expired.sort();
        let removed = expired
            .into_iter()
            .take(limit_len(limit))
            .filter(|(_, ticket)| stored.remove(ticket).is_some())
            .count();
        std::future::ready(Ok(count(removed)))
    }

    fn erase_owner(
        &self,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<u64, PushStoreError>> + Send {
        let mut stored = self.receipts();
        let before = stored.len();
        stored.retain(|_, due| due.receipt.owner_id != owner_id);
        let removed = count(before - stored.len());
        std::future::ready(Ok(removed))
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::*;
    use crate::{DeliveryKind, DevicePlatform, PushDeliveryStatus, PushOutcome, PushRejection};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const CAP: NonZeroU32 = NonZeroU32::new(2).expect("two is not zero");

    fn token(value: &str) -> DeviceToken {
        DeviceToken::new(value).expect("valid test token")
    }

    fn at(minutes: i64) -> Timestamp {
        Timestamp::UNIX_EPOCH + SignedDuration::from_mins(minutes)
    }

    fn registration(owner_id: Uuid, value: &str, minutes: i64) -> DeviceRegistration {
        DeviceRegistration::new(owner_id, token(value), DevicePlatform::Android, at(minutes))
    }

    async fn tokens(registry: &MemoryDeviceRegistry, owner_id: Uuid) -> Vec<String> {
        registry
            .list_for_owner(owner_id)
            .await
            .expect("memory list")
            .iter()
            .map(|device| device.token.expose().to_owned())
            .collect()
    }

    #[tokio::test]
    async fn the_cap_evicts_the_least_recently_registered_device() -> TestResult {
        let registry = MemoryDeviceRegistry::new().with_devices_per_owner(CAP);
        let owner = Uuid::now_v7();
        registry.register(registration(owner, "a", 1)).await?;
        registry.register(registration(owner, "b", 2)).await?;
        registry.register(registration(owner, "a", 3)).await?;
        let outcome = registry.register(registration(owner, "c", 4)).await?;
        assert_eq!(outcome.evicted, 1);
        assert_eq!(tokens(&registry, owner).await, ["c", "a"]);
        Ok(())
    }

    #[tokio::test]
    async fn rotation_replaces_the_predecessor_without_evicting() -> TestResult {
        let registry = MemoryDeviceRegistry::new().with_devices_per_owner(CAP);
        let owner = Uuid::now_v7();
        registry.register(registration(owner, "a", 1)).await?;
        registry.register(registration(owner, "b", 2)).await?;
        let outcome = registry
            .rotate(token("a"), registration(owner, "a2", 3))
            .await?;
        assert_eq!(outcome.evicted, 0);
        assert_eq!(tokens(&registry, owner).await, ["a2", "b"]);
        Ok(())
    }

    #[tokio::test]
    async fn a_token_moves_to_the_owner_who_registered_it_last() -> TestResult {
        let registry = MemoryDeviceRegistry::new();
        let (first, second) = (Uuid::now_v7(), Uuid::now_v7());
        registry.register(registration(first, "shared", 1)).await?;
        registry.register(registration(second, "shared", 2)).await?;
        assert!(tokens(&registry, first).await.is_empty());
        assert_eq!(tokens(&registry, second).await, ["shared"]);
        assert!(!registry.unregister(first, token("shared")).await?);
        Ok(())
    }

    #[tokio::test]
    async fn dead_outcomes_remove_only_tokens_registered_before_the_send() -> TestResult {
        let registry = MemoryDeviceRegistry::new();
        let owner = Uuid::now_v7();
        registry.register(registration(owner, "old", 1)).await?;
        registry.register(registration(owner, "fresh", 5)).await?;
        let dead = |value: &str| PushOutcome {
            token: token(value),
            status: PushDeliveryStatus::Rejected(PushRejection::DeviceNotRegistered),
        };
        let removed = registry
            .invalidate_dead_tokens(&[dead("old"), dead("fresh")], at(3))
            .await?;
        assert_eq!(removed, 1);
        assert_eq!(tokens(&registry, owner).await, ["fresh"]);
        assert_eq!(registry.erase_owner(owner).await?, 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_claim_is_held_once_until_released() -> TestResult {
        let store = MemoryDeliveryClaimStore::new();
        let claim = DeliveryClaim::new(
            Uuid::now_v7(),
            jiff::civil::Date::new(2026, 9, 27).expect("valid date"),
            DeliveryKind::new("daily_reminder")?,
        );
        let first = store
            .claim(claim.clone(), at(0))
            .await?
            .ok_or("free claim")?;
        assert!(store.claim(claim.clone(), at(1)).await?.is_none());
        assert!(store.release(claim.clone(), first).await?);
        assert!(!store.is_claimed(&claim));
        let second = store
            .claim(claim.clone(), at(2))
            .await?
            .ok_or("free claim")?;
        assert!(!store.release(claim.clone(), first).await?);
        assert!(store.is_claimed(&claim));
        assert!(store.release(claim, second).await?);
        Ok(())
    }

    #[tokio::test]
    async fn claims_before_the_cutoff_purge_oldest_first_in_batches() -> TestResult {
        let store = MemoryDeliveryClaimStore::new();
        let owner = Uuid::now_v7();
        let kind = DeliveryKind::new("daily_reminder")?;
        let claim = |day| {
            DeliveryClaim::new(
                owner,
                jiff::civil::Date::new(2026, 9, day).expect("valid date"),
                kind.clone(),
            )
        };
        for day in [24, 25, 26, 27] {
            store.claim(claim(day), at(0)).await?;
        }
        let cutoff = claim(27).local_date;
        let one = NonZeroU32::MIN;
        assert_eq!(store.purge(cutoff, one).await?, 1);
        assert!(!store.is_claimed(&claim(24)));
        assert!(store.is_claimed(&claim(25)));
        assert_eq!(store.purge(cutoff, CAP).await?, 2);
        assert_eq!(store.purge(cutoff, CAP).await?, 0);
        assert!(store.is_claimed(&claim(27)));
        Ok(())
    }

    fn pending(ticket: &str, sent_minutes: i64) -> PendingReceipt {
        owned_pending(Uuid::nil(), ticket, sent_minutes)
    }

    fn owned_pending(owner_id: Uuid, ticket: &str, sent_minutes: i64) -> PendingReceipt {
        PendingReceipt {
            ticket: PushTicketId::new(ticket).expect("valid test ticket"),
            owner_id,
            token: token(&format!("token-{ticket}")),
            sent_at: at(sent_minutes),
        }
    }

    fn tickets(receipts: &[PendingReceipt]) -> Vec<&str> {
        receipts
            .iter()
            .map(|receipt| receipt.ticket.as_str())
            .collect()
    }

    #[tokio::test]
    async fn due_tickets_are_taken_oldest_first_and_move_back() -> TestResult {
        let store = MemoryPendingReceiptStore::new();
        store
            .record(vec![pending("b", 0), pending("a", 0)], at(10))
            .await?;
        store.record(vec![pending("c", 5)], at(15)).await?;
        assert_eq!(store.record(vec![pending("a", 0)], at(99)).await?, 0);

        assert!(store.take_due(at(9), at(30), CAP).await?.is_empty());
        let first = store.take_due(at(20), at(30), CAP).await?;
        assert_eq!(tickets(&first), ["a", "b"]);
        let second = store.take_due(at(20), at(30), CAP).await?;
        assert_eq!(tickets(&second), ["c"]);
        let retried = store.take_due(at(30), at(45), CAP).await?;
        assert_eq!(tickets(&retried), ["a", "b"]);
        Ok(())
    }

    #[tokio::test]
    async fn settled_and_expired_tickets_are_deleted() -> TestResult {
        let store = MemoryPendingReceiptStore::new();
        store
            .record(
                vec![pending("a", 0), pending("b", 1), pending("c", 2)],
                at(0),
            )
            .await?;
        let a = PushTicketId::new("a")?;
        assert_eq!(store.delete(vec![a.clone(), a]).await?, 1);
        assert_eq!(store.purge(at(2), CAP).await?, 1);
        assert_eq!(tickets(&store.pending()), ["c"]);
        Ok(())
    }

    #[tokio::test]
    async fn erasing_an_owner_removes_only_their_tickets() -> TestResult {
        let store = MemoryPendingReceiptStore::new();
        let (erased, kept) = (Uuid::now_v7(), Uuid::now_v7());
        store
            .record(
                vec![
                    owned_pending(erased, "a", 0),
                    owned_pending(kept, "b", 0),
                    owned_pending(erased, "c", 0),
                ],
                at(0),
            )
            .await?;
        assert_eq!(store.erase_owner(erased).await?, 2);
        assert_eq!(store.erase_owner(erased).await?, 0);
        assert_eq!(tickets(&store.pending()), ["b"]);
        Ok(())
    }
}
