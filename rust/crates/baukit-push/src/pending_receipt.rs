//! Deferred receipt polling for notifications the provider accepted but had not settled.

use std::{collections::BTreeMap, num::NonZeroU32};

use jiff::{SignedDuration, Timestamp};
use thiserror::Error;
use uuid::Uuid;

use crate::{
    DeviceRegistry, DeviceToken, PushDeliveryStatus, PushError, PushOutcome, PushReceiptSource,
    PushStoreError, PushTicketId,
};

/// How long a recorded ticket waits before its first poll, and between polls.
///
/// Expo recommends checking receipts 15 minutes after the send.
pub const RECEIPT_POLL_DELAY: SignedDuration = SignedDuration::from_mins(15);

/// How long the provider keeps a receipt after the send.
///
/// Expo clears receipts after 24 hours. A ticket older than this never
/// settles; [`PendingReceiptStore::purge`] removes it.
pub const RECEIPT_RETENTION: SignedDuration = SignedDuration::from_hours(24);

/// An accepted notification whose receipt has not been read yet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingReceipt {
    /// The ticket the provider issued for the notification.
    pub ticket: PushTicketId,
    /// The account the notification went to; erasing it removes the ticket.
    pub owner_id: Uuid,
    /// The device token the notification went to.
    pub token: DeviceToken,
    /// The instant the send started; invalidation compares it.
    pub sent_at: Timestamp,
}

/// Storage port for tickets whose receipts are still outstanding.
///
/// Each ticket carries a due instant. [`PendingReceiptStore::take_due`] moves
/// the tickets it returns to a later due instant, so concurrent pollers take
/// disjoint batches and a ticket that stays unsettled goes to the back of the
/// queue instead of blocking newer ones.
pub trait PendingReceiptStore: Send + Sync + 'static {
    /// Records tickets first due at `due_at`; returns how many were new.
    ///
    /// A ticket that is already recorded is left unchanged. A ticket whose owner no
    /// longer has the device token registered is skipped, so a send that ends after
    /// the owner's erasure leaves nothing behind.
    fn record(
        &self,
        receipts: Vec<PendingReceipt>,
        due_at: Timestamp,
    ) -> impl Future<Output = Result<u64, PushStoreError>> + Send;

    /// Takes up to `limit` tickets due at or before `now`, oldest due first,
    /// and makes them due again at `retry_at`.
    fn take_due(
        &self,
        now: Timestamp,
        retry_at: Timestamp,
        limit: NonZeroU32,
    ) -> impl Future<Output = Result<Vec<PendingReceipt>, PushStoreError>> + Send;

    /// Deletes tickets whose receipts settled; returns how many went.
    fn delete(
        &self,
        tickets: Vec<PushTicketId>,
    ) -> impl Future<Output = Result<u64, PushStoreError>> + Send;

    /// Deletes up to `limit` tickets sent before `sent_before`; returns how many went.
    ///
    /// Pass `now - RECEIPT_RETENTION`. Call it again until it returns less
    /// than `limit`.
    fn purge(
        &self,
        sent_before: Timestamp,
        limit: NonZeroU32,
    ) -> impl Future<Output = Result<u64, PushStoreError>> + Send;

    /// Deletes every ticket of one owner; returns how many went.
    fn erase_owner(
        &self,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<u64, PushStoreError>> + Send;

    /// Records every [`PushDeliveryStatus::Accepted`] outcome of one send to `owner_id`.
    ///
    /// Call it after [`PushSender::send`](crate::PushSender::send) with the
    /// instant the send started. The tickets are first due
    /// [`RECEIPT_POLL_DELAY`] later. Outcomes without an accepted ticket cost
    /// no store round trip.
    fn record_accepted(
        &self,
        owner_id: Uuid,
        outcomes: &[PushOutcome],
        sent_at: Timestamp,
    ) -> impl Future<Output = Result<u64, PushStoreError>> + Send {
        let receipts = accepted_receipts(owner_id, outcomes, sent_at);
        async move {
            if receipts.is_empty() {
                return Ok(0);
            }
            self.record(receipts, sent_at + RECEIPT_POLL_DELAY).await
        }
    }
}

/// Returns a pending receipt for each accepted outcome of one send to `owner_id`.
#[must_use]
pub fn accepted_receipts(
    owner_id: Uuid,
    outcomes: &[PushOutcome],
    sent_at: Timestamp,
) -> Vec<PendingReceipt> {
    outcomes
        .iter()
        .filter_map(|outcome| match &outcome.status {
            PushDeliveryStatus::Accepted(ticket) => Some(PendingReceipt {
                ticket: ticket.clone(),
                owner_id,
                token: outcome.token.clone(),
                sent_at,
            }),
            PushDeliveryStatus::Delivered | PushDeliveryStatus::Rejected(_) => None,
        })
        .collect()
}

/// What one [`poll_pending_receipts`] run did.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ReceiptPoll {
    /// Tickets taken from the store. Fewer than the limit means the queue is drained.
    pub taken: u64,
    /// Tickets whose receipt settled and that were deleted.
    pub settled: u64,
    /// Device tokens removed from the registry.
    pub invalidated: u64,
}

/// A failure that stopped a receipt poll.
///
/// Taken tickets stay recorded and come due again after [`RECEIPT_POLL_DELAY`].
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum ReceiptPollError {
    /// The pending receipt store or the registry failed.
    #[error(transparent)]
    Store(#[from] PushStoreError),
    /// The provider's receipt request failed.
    #[error(transparent)]
    Push(#[from] PushError),
}

/// Polls one batch of due receipts and applies what settled.
///
/// Takes up to `limit` due tickets, fetches their receipts, invalidates every
/// `DeviceNotRegistered` token with the `sent_at` of its own send, and deletes
/// the settled tickets, then counts them in `push_receipts_total`. Tickets
/// without a receipt yet stay recorded for a later run. Invalidation runs before deletion, so a failure in between
/// repeats the invalidation on the next run, which removes nothing new.
///
/// # Errors
///
/// Returns [`ReceiptPollError`] when the store, the registry, or the receipt
/// request fails.
pub async fn poll_pending_receipts<S, P, R>(
    source: &S,
    pending: &P,
    registry: &R,
    now: Timestamp,
    limit: NonZeroU32,
) -> Result<ReceiptPoll, ReceiptPollError>
where
    S: PushReceiptSource + ?Sized,
    P: PendingReceiptStore + ?Sized,
    R: DeviceRegistry + ?Sized,
{
    let due = pending
        .take_due(now, now + RECEIPT_POLL_DELAY, limit)
        .await?;
    let taken = count(due.len());
    if due.is_empty() {
        return Ok(ReceiptPoll::default());
    }
    let receipts = source
        .receipts(due.iter().map(|receipt| receipt.ticket.clone()).collect())
        .await?;

    let mut dead_by_send = BTreeMap::<Timestamp, Vec<DeviceToken>>::new();
    let mut settled = Vec::new();
    let mut settled_receipts = Vec::new();
    for pending_receipt in due {
        let Some(receipt) = receipts.get(&pending_receipt.ticket) else {
            continue;
        };
        settled_receipts.push(receipt);
        if receipt.is_token_dead() {
            dead_by_send
                .entry(pending_receipt.sent_at)
                .or_default()
                .push(pending_receipt.token);
        }
        settled.push(pending_receipt.ticket);
    }

    let mut invalidated = 0;
    for (sent_at, mut tokens) in dead_by_send {
        tokens.sort();
        tokens.dedup();
        invalidated += registry.invalidate(tokens, sent_at).await?;
    }
    let settled = if settled.is_empty() {
        0
    } else {
        pending.delete(settled).await?
    };
    crate::metrics::record_receipts(settled_receipts);
    Ok(ReceiptPoll {
        taken,
        settled,
        invalidated,
    })
}

fn count(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

#[cfg(test)]
#[cfg(feature = "test-support")]
mod tests {
    use super::*;
    use crate::{
        DevicePlatform, DeviceRegistration, FakePushSender, MemoryDeviceRegistry,
        MemoryPendingReceiptStore, PushMessage, PushReceipt, PushRejection, PushSender,
    };

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const LIMIT: NonZeroU32 = NonZeroU32::new(10).expect("ten is not zero");

    fn at(minutes: i64) -> Timestamp {
        Timestamp::UNIX_EPOCH + SignedDuration::from_mins(minutes)
    }

    fn token(value: &str) -> DeviceToken {
        DeviceToken::new(value).expect("valid test token")
    }

    async fn register(registry: &MemoryDeviceRegistry, owner_id: Uuid, value: &str, minutes: i64) {
        registry
            .register(DeviceRegistration::new(
                owner_id,
                token(value),
                DevicePlatform::Ios,
                at(minutes),
            ))
            .await
            .expect("memory register");
    }

    async fn registered(registry: &MemoryDeviceRegistry, owner_id: Uuid) -> Vec<String> {
        let mut tokens = registry
            .list_for_owner(owner_id)
            .await
            .expect("memory list")
            .into_iter()
            .map(|device| device.token.expose().to_owned())
            .collect::<Vec<_>>();
        tokens.sort();
        tokens
    }

    #[tokio::test]
    async fn settled_receipts_are_counted_by_outcome() -> TestResult {
        use metrics_util::debugging::{DebugValue, DebuggingRecorder};

        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let sender = FakePushSender::new();
        let pending = MemoryPendingReceiptStore::new();
        let registry = MemoryDeviceRegistry::new();
        let owner = Uuid::now_v7();
        let names = ["fine", "refused", "slow"];
        for name in names {
            register(&registry, owner, name, 0).await;
            sender.accept_without_receipt(token(name)).await;
        }
        let sent_at = at(1);
        let outcomes = sender
            .send(
                names
                    .iter()
                    .map(|name| PushMessage::new(token(name), "t", "b"))
                    .collect(),
            )
            .await?;
        pending.record_accepted(owner, &outcomes, sent_at).await?;
        sender
            .settle_receipt(token("fine"), PushReceipt::Delivered)
            .await;
        sender
            .settle_receipt(
                token("refused"),
                PushReceipt::Rejected(PushRejection::Other("MessageTooBig".into())),
            )
            .await;

        poll_pending_receipts(
            &sender,
            &pending,
            &registry,
            sent_at + RECEIPT_POLL_DELAY,
            LIMIT,
        )
        .await?;

        let mut counts = Vec::new();
        for (key, _, _, value) in snapshotter.snapshot().into_vec() {
            if key.key().name() != crate::PUSH_RECEIPTS_TOTAL {
                continue;
            }
            let outcome = key
                .key()
                .labels()
                .find(|label| label.key() == "outcome")
                .map(|label| label.value().to_owned());
            let DebugValue::Counter(count) = value else {
                return Err("not a counter".into());
            };
            counts.push((outcome, count));
        }
        counts.sort();
        assert_eq!(
            counts,
            [
                (Some("delivered".to_owned()), 1),
                (Some("rejected".to_owned()), 1),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_late_device_not_registered_receipt_removes_the_token() -> TestResult {
        let sender = FakePushSender::new();
        let pending = MemoryPendingReceiptStore::new();
        let registry = MemoryDeviceRegistry::new();
        let owner = Uuid::now_v7();
        let names = ["fine", "gone", "reinstalled", "slow"];
        for name in names {
            register(&registry, owner, name, 0).await;
            sender.accept_without_receipt(token(name)).await;
        }

        let sent_at = at(1);
        let outcomes = sender
            .send(
                names
                    .iter()
                    .map(|name| PushMessage::new(token(name), "t", "b"))
                    .collect(),
            )
            .await?;
        assert_eq!(pending.record_accepted(owner, &outcomes, sent_at).await?, 4);
        assert_eq!(
            poll_pending_receipts(&sender, &pending, &registry, at(5), LIMIT).await?,
            ReceiptPoll::default(),
            "nothing is due before the poll delay"
        );

        let dead = PushReceipt::Rejected(PushRejection::DeviceNotRegistered);
        sender
            .settle_receipt(token("fine"), PushReceipt::Delivered)
            .await;
        sender.settle_receipt(token("gone"), dead.clone()).await;
        sender.settle_receipt(token("reinstalled"), dead).await;
        register(&registry, owner, "reinstalled", 10).await;

        let due_at = sent_at + RECEIPT_POLL_DELAY;
        let poll = poll_pending_receipts(&sender, &pending, &registry, due_at, LIMIT).await?;
        assert_eq!(
            poll,
            ReceiptPoll {
                taken: 4,
                settled: 3,
                invalidated: 1
            }
        );
        assert_eq!(
            registered(&registry, owner).await,
            ["fine", "reinstalled", "slow"],
            "a registration after the send outlives the receipt"
        );
        let still_pending = pending.pending();
        assert_eq!(still_pending.len(), 1);
        assert_eq!(still_pending[0].token, token("slow"));

        assert_eq!(
            poll_pending_receipts(&sender, &pending, &registry, due_at, LIMIT)
                .await?
                .taken,
            0,
            "a still-pending ticket waits for the next delay"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_receipt_request_keeps_the_tickets() -> TestResult {
        let sender = FakePushSender::new();
        let pending = MemoryPendingReceiptStore::new();
        let registry = MemoryDeviceRegistry::new();
        sender.accept_without_receipt(token("slow")).await;
        let outcomes = sender
            .send(vec![PushMessage::new(token("slow"), "t", "b")])
            .await?;
        pending
            .record_accepted(Uuid::now_v7(), &outcomes, at(0))
            .await?;

        sender
            .fail_with(PushError::Transport {
                class: baukit_http::RetryClass::Unavailable,
            })
            .await;
        let error = poll_pending_receipts(&sender, &pending, &registry, at(20), LIMIT)
            .await
            .expect_err("the receipt request fails");
        assert!(matches!(error, ReceiptPollError::Push(_)));
        assert_eq!(pending.pending().len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn settled_outcomes_record_nothing() -> TestResult {
        let pending = MemoryPendingReceiptStore::new();
        let outcomes = [PushOutcome {
            token: token("fine"),
            status: PushDeliveryStatus::Delivered,
        }];
        let owner = Uuid::now_v7();
        assert_eq!(pending.record_accepted(owner, &outcomes, at(0)).await?, 0);
        assert!(accepted_receipts(owner, &outcomes, at(0)).is_empty());
        Ok(())
    }
}
