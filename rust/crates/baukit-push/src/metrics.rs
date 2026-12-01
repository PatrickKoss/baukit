//! Send and receipt counters. Labels are static outcome names, never tokens or owners.

use crate::{PushDeliveryStatus, PushOutcome, PushReceipt, PushRejection};

/// Counter of notifications by `outcome`, one sample per notification per send attempt.
pub const PUSH_NOTIFICATIONS_TOTAL: &str = "push_notifications_total";

/// Counter of settled receipts by `outcome`, one sample per ticket that a receipt
/// poll settled and deleted.
pub const PUSH_RECEIPTS_TOTAL: &str = "push_receipts_total";

/// The `outcome` label of both counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Delivered,
    Accepted,
    TokenDead,
    Rejected,
    Failed,
}

impl Outcome {
    const ALL: [Self; 5] = [
        Self::Delivered,
        Self::Accepted,
        Self::TokenDead,
        Self::Rejected,
        Self::Failed,
    ];
    const RECEIPTS: [Self; 3] = [Self::Delivered, Self::TokenDead, Self::Rejected];

    const fn as_str(self) -> &'static str {
        match self {
            Self::Delivered => "delivered",
            Self::Accepted => "accepted",
            Self::TokenDead => "token_dead",
            Self::Rejected => "rejected",
            Self::Failed => "failed",
        }
    }

    const fn of_receipt(receipt: &PushReceipt) -> Self {
        match receipt {
            PushReceipt::Delivered => Self::Delivered,
            PushReceipt::Rejected(PushRejection::DeviceNotRegistered) => Self::TokenDead,
            PushReceipt::Rejected(_) => Self::Rejected,
        }
    }

    const fn of_status(status: &PushDeliveryStatus) -> Self {
        match status {
            PushDeliveryStatus::Delivered => Self::Delivered,
            PushDeliveryStatus::Accepted(_) => Self::Accepted,
            PushDeliveryStatus::Rejected(PushRejection::DeviceNotRegistered) => Self::TokenDead,
            PushDeliveryStatus::Rejected(_) => Self::Rejected,
        }
    }
}

pub(crate) fn describe() {
    metrics::describe_counter!(
        PUSH_NOTIFICATIONS_TOTAL,
        "Push notifications by send outcome"
    );
    for outcome in Outcome::ALL {
        metrics::counter!(PUSH_NOTIFICATIONS_TOTAL, "outcome" => outcome.as_str()).increment(0);
    }
    metrics::describe_counter!(PUSH_RECEIPTS_TOTAL, "Push receipts by settled outcome");
    for outcome in Outcome::RECEIPTS {
        metrics::counter!(PUSH_RECEIPTS_TOTAL, "outcome" => outcome.as_str()).increment(0);
    }
}

pub(crate) fn record_receipts<'a>(receipts: impl IntoIterator<Item = &'a PushReceipt>) {
    for receipt in receipts {
        let outcome = Outcome::of_receipt(receipt);
        metrics::counter!(PUSH_RECEIPTS_TOTAL, "outcome" => outcome.as_str()).increment(1);
    }
}

pub(crate) fn record_outcomes(outcomes: &[PushOutcome]) {
    for pushed in outcomes {
        let outcome = Outcome::of_status(&pushed.status);
        metrics::counter!(PUSH_NOTIFICATIONS_TOTAL, "outcome" => outcome.as_str()).increment(1);
    }
}

/// Counts notifications a failed request left unsent, whatever the [`crate::PushError`],
/// including [`crate::PushError::Refused`].
pub(crate) fn record_failed(count: usize) {
    let count = u64::try_from(count).unwrap_or(u64::MAX);
    metrics::counter!(PUSH_NOTIFICATIONS_TOTAL, "outcome" => Outcome::Failed.as_str())
        .increment(count);
}

#[cfg(test)]
mod tests {
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};

    use super::*;
    use crate::{DeviceToken, PushTicketId};

    fn outcome(status: PushDeliveryStatus) -> Result<PushOutcome, Box<dyn std::error::Error>> {
        Ok(PushOutcome {
            token: DeviceToken::new("ExponentPushToken[secret-token]")?,
            status,
        })
    }

    fn counts_of(
        snapshotter: &metrics_util::debugging::Snapshotter,
        name: &str,
    ) -> Result<Vec<(String, u64)>, Box<dyn std::error::Error>> {
        let mut counts = Vec::new();
        for (key, _, _, value) in snapshotter.snapshot().into_vec() {
            if key.key().name() != name {
                continue;
            }
            let labels = key.key().labels().collect::<Vec<_>>();
            let [label] = labels.as_slice() else {
                return Err(format!("{name} has labels {labels:?}").into());
            };
            assert_eq!(label.key(), "outcome");
            let DebugValue::Counter(count) = value else {
                return Err("not a counter".into());
            };
            counts.push((label.value().to_owned(), count));
        }
        counts.sort();
        Ok(counts)
    }

    #[test]
    fn receipts_count_by_outcome_from_zero() -> Result<(), Box<dyn std::error::Error>> {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let receipts = [
            PushReceipt::Delivered,
            PushReceipt::Delivered,
            PushReceipt::Rejected(PushRejection::DeviceNotRegistered),
        ];
        metrics::with_local_recorder(&recorder, || {
            describe();
            record_receipts(&receipts);
        });
        assert_eq!(
            counts_of(&snapshotter, PUSH_RECEIPTS_TOTAL)?,
            vec![
                ("delivered".to_owned(), 2),
                ("rejected".to_owned(), 0),
                ("token_dead".to_owned(), 1),
            ]
        );
        Ok(())
    }

    #[test]
    fn sends_count_by_outcome_without_token_labels() -> Result<(), Box<dyn std::error::Error>> {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let outcomes = vec![
            outcome(PushDeliveryStatus::Delivered)?,
            outcome(PushDeliveryStatus::Accepted(PushTicketId::new("ticket-1")?))?,
            outcome(PushDeliveryStatus::Rejected(
                PushRejection::DeviceNotRegistered,
            ))?,
            outcome(PushDeliveryStatus::Rejected(PushRejection::Other(
                "x".into(),
            )))?,
        ];
        metrics::with_local_recorder(&recorder, || {
            describe();
            record_outcomes(&outcomes);
            record_failed(3);
        });
        let counts = counts_of(&snapshotter, PUSH_NOTIFICATIONS_TOTAL)?;
        assert_eq!(
            counts,
            vec![
                ("accepted".to_owned(), 1),
                ("delivered".to_owned(), 1),
                ("failed".to_owned(), 3),
                ("rejected".to_owned(), 1),
                ("token_dead".to_owned(), 1),
            ]
        );
        Ok(())
    }
}
