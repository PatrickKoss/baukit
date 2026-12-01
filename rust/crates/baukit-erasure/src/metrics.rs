//! Erasure saga step counter. Labels come from closed enums, never subjects or ids.

/// Counter of erasure saga steps by `step` and `outcome`.
pub const ERASURE_STEPS_TOTAL: &str = "erasure_steps_total";

/// One step of the erasure saga.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Step {
    /// Product rows deleted and the subject fenced in one transaction.
    ProductErase,
    /// An operator fenced a subject inside the caller's transaction.
    OperatorFence,
    /// The identity provider call made inline after the commit.
    IdentityInline,
    /// The identity provider call made by the worker.
    IdentityJob,
}

impl Step {
    const ALL: [Self; 4] = [
        Self::ProductErase,
        Self::OperatorFence,
        Self::IdentityInline,
        Self::IdentityJob,
    ];

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::ProductErase => "product_erase",
            Self::OperatorFence => "operator_fence",
            Self::IdentityInline => "identity_inline",
            Self::IdentityJob => "identity_job",
        }
    }
}

/// How a step ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Outcome {
    Success,
    Retry,
    Failure,
}

impl Outcome {
    const ALL: [Self; 3] = [Self::Success, Self::Retry, Self::Failure];

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Retry => "retry",
            Self::Failure => "failure",
        }
    }
}

/// Registers every `step` and `outcome` pair at zero.
pub(crate) fn describe() {
    metrics::describe_counter!(
        ERASURE_STEPS_TOTAL,
        "Erasure saga steps by step and outcome"
    );
    for step in Step::ALL {
        for outcome in Outcome::ALL {
            metrics::counter!(ERASURE_STEPS_TOTAL, "step" => step.as_str(), "outcome" => outcome.as_str())
                .increment(0);
        }
    }
}

/// Counts one step and logs a step line. Failures log at `warn` without the error text.
pub(crate) fn record(step: Step, outcome: Outcome) {
    metrics::counter!(ERASURE_STEPS_TOTAL, "step" => step.as_str(), "outcome" => outcome.as_str())
        .increment(1);
    match outcome {
        Outcome::Success => {
            tracing::info!(
                step = step.as_str(),
                outcome = outcome.as_str(),
                "erasure step"
            );
        }
        Outcome::Retry | Outcome::Failure => {
            tracing::warn!(
                step = step.as_str(),
                outcome = outcome.as_str(),
                "erasure step"
            );
        }
    }
}

/// Counts a step from its result: `Ok` is success, `Err` is failure.
pub(crate) fn record_result<T, E>(step: Step, result: Result<T, E>) -> Result<T, E> {
    record(
        step,
        if result.is_ok() {
            Outcome::Success
        } else {
            Outcome::Failure
        },
    );
    result
}

/// Counts a worker attempt: retryable errors and deferrals are retries.
pub(crate) fn record_job(
    result: Result<(), baukit_jobs::JobError>,
) -> Result<(), baukit_jobs::JobError> {
    let outcome = match &result {
        Ok(()) => Outcome::Success,
        Err(error) if error.is_retryable() => Outcome::Retry,
        Err(_) => Outcome::Failure,
    };
    record(Step::IdentityJob, outcome);
    result
}

#[cfg(test)]
mod tests {
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};

    use super::*;

    #[test]
    fn steps_count_by_step_and_outcome_from_zero() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            describe();
            let _ = record_result::<(), ()>(Step::ProductErase, Ok(()));
            let _ = record_result::<(), ()>(Step::OperatorFence, Err(()));
            let _ = record_job(Err(baukit_jobs::JobError::retryable("busy")));
            let _ = record_job(Err(baukit_jobs::JobError::permanent("gone")));
        });
        let mut counts = Vec::new();
        for (key, _, _, value) in snapshotter.snapshot().into_vec() {
            assert_eq!(key.key().name(), ERASURE_STEPS_TOTAL);
            let labels: Vec<String> = key.key().labels().map(|l| l.value().to_owned()).collect();
            let DebugValue::Counter(count) = value else {
                panic!("not a counter");
            };
            counts.push((labels.join("/"), count));
        }
        counts.sort();
        assert_eq!(counts.len(), 12);
        let get = |name: &str| counts.iter().find(|(key, _)| key == name).map(|(_, c)| *c);
        assert_eq!(get("product_erase/success"), Some(1));
        assert_eq!(get("operator_fence/failure"), Some(1));
        assert_eq!(get("identity_job/retry"), Some(1));
        assert_eq!(get("identity_job/failure"), Some(1));
        assert_eq!(get("identity_inline/success"), Some(0));
    }

    #[test]
    fn registering_again_keeps_recorded_counts() {
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            describe();
            let _ = record_result::<(), ()>(Step::ProductErase, Ok(()));
            describe();
        });
        let total: u64 = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, value)| match value {
                metrics_util::debugging::DebugValue::Counter(count)
                    if key.key().name() == ERASURE_STEPS_TOTAL =>
                {
                    Some(count)
                }
                _ => None,
            })
            .sum();
        assert_eq!(total, 1);
    }
}
