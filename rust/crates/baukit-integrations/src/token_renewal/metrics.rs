//! Counter of renewals. The label names the outcome, never an owner, a connection or a token.

/// Counter of ended renewals by `outcome`.
pub const INTEGRATION_TOKEN_RENEWALS_TOTAL: &str = "integration_token_renewals_total";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Outcome {
    Renewed,
    Superseded,
    Disconnected,
    Refused,
    TryLater,
    AnswerLost,
    Unreadable,
    Misconfigured,
    NotStored,
}

impl Outcome {
    const ALL: [Self; 9] = [
        Self::Renewed,
        Self::Superseded,
        Self::Disconnected,
        Self::Refused,
        Self::TryLater,
        Self::AnswerLost,
        Self::Unreadable,
        Self::Misconfigured,
        Self::NotStored,
    ];

    const fn as_str(self) -> &'static str {
        match self {
            Self::Renewed => "renewed",
            Self::Superseded => "superseded",
            Self::Disconnected => "disconnected",
            Self::Refused => "refused",
            Self::TryLater => "try_later",
            Self::AnswerLost => "answer_lost",
            Self::Unreadable => "unreadable",
            Self::Misconfigured => "misconfigured",
            Self::NotStored => "not_stored",
        }
    }

    const fn needs_operator(self) -> bool {
        matches!(
            self,
            Self::Unreadable | Self::Misconfigured | Self::NotStored
        )
    }
}

/// Registers every outcome at zero.
pub(super) fn describe() {
    metrics::describe_counter!(
        INTEGRATION_TOKEN_RENEWALS_TOTAL,
        "Requests for new provider tokens by outcome"
    );
    for outcome in Outcome::ALL {
        metrics::counter!(INTEGRATION_TOKEN_RENEWALS_TOTAL, "outcome" => outcome.as_str())
            .increment(0);
    }
}

/// `attempt` tells one connection that keeps failing from many that failed once.
pub(super) fn observe(outcome: Outcome, attempt: u32) {
    metrics::counter!(INTEGRATION_TOKEN_RENEWALS_TOTAL, "outcome" => outcome.as_str()).increment(1);
    let outcome_label = outcome.as_str();
    if outcome.needs_operator() {
        tracing::warn!(
            outcome = outcome_label,
            attempt,
            "a provider token was not renewed"
        );
    } else {
        tracing::info!(outcome = outcome_label, attempt, "provider token renewal");
    }
}
