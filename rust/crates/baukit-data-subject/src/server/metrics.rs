//! Data subject request counter. Labels come from closed enums, never subjects or clients.

use super::DataSubjectError;
use crate::{OperationKind, OperationResource};

/// Counter of data subject requests by `kind` and `outcome`.
pub const DATA_SUBJECT_REQUESTS_TOTAL: &str = "data_subject_requests_total";

/// The `kind` label of a request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RequestKind {
    Erasure,
    Export,
}

impl RequestKind {
    const ALL: [Self; 2] = [Self::Erasure, Self::Export];

    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Erasure => "erasure",
            Self::Export => "export",
        }
    }
}

pub(super) const fn request_kind(kind: OperationKind) -> RequestKind {
    match kind {
        OperationKind::Erasure => RequestKind::Erasure,
        OperationKind::Export => RequestKind::Export,
    }
}

/// How the intake of one request ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RequestOutcome {
    Accepted,
    Replayed,
    Conflict,
    Failed,
}

impl RequestOutcome {
    const ALL: [Self; 4] = [Self::Accepted, Self::Replayed, Self::Conflict, Self::Failed];

    const fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Replayed => "replayed",
            Self::Conflict => "conflict",
            Self::Failed => "failed",
        }
    }
}

/// A started operation, new or replayed from its idempotency key.
pub(super) enum Intake {
    Accepted(OperationResource),
    Replayed(OperationResource),
}

/// Registers every `kind` and `outcome` pair at zero.
pub(crate) fn describe() {
    metrics::describe_counter!(
        DATA_SUBJECT_REQUESTS_TOTAL,
        "Data subject requests by kind and intake outcome"
    );
    for kind in RequestKind::ALL {
        for outcome in RequestOutcome::ALL {
            metrics::counter!(DATA_SUBJECT_REQUESTS_TOTAL, "kind" => kind.as_str(), "outcome" => outcome.as_str())
                .increment(0);
        }
    }
}

/// Counts one request intake and logs its outcome with the operation id, never the subject.
pub(super) fn record_intake(
    kind: OperationKind,
    intake: Result<Intake, DataSubjectError>,
) -> Result<OperationResource, DataSubjectError> {
    let (outcome, result) = match intake {
        Ok(Intake::Accepted(operation)) => (RequestOutcome::Accepted, Ok(operation)),
        Ok(Intake::Replayed(operation)) => (RequestOutcome::Replayed, Ok(operation)),
        Err(DataSubjectError::Conflict) => {
            (RequestOutcome::Conflict, Err(DataSubjectError::Conflict))
        }
        Err(error) => (RequestOutcome::Failed, Err(error)),
    };
    record(request_kind(kind), outcome);
    match &result {
        Ok(operation) => tracing::info!(
            kind = request_kind(kind).as_str(),
            outcome = outcome.as_str(),
            operation_id = %operation.operation_id,
            "data subject request",
        ),
        Err(_) => tracing::warn!(
            kind = request_kind(kind).as_str(),
            outcome = outcome.as_str(),
            "data subject request",
        ),
    }
    result
}

fn record(kind: RequestKind, outcome: RequestOutcome) {
    metrics::counter!(DATA_SUBJECT_REQUESTS_TOTAL, "kind" => kind.as_str(), "outcome" => outcome.as_str())
        .increment(1);
}

#[cfg(test)]
mod tests {
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};

    use super::*;

    #[test]
    fn requests_count_by_kind_and_outcome_from_zero() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            describe();
            let _ = record_intake(OperationKind::Erasure, Err(DataSubjectError::Conflict));
            let _ = record_intake(OperationKind::Export, Err(DataSubjectError::Database));
            let _ = record_intake(OperationKind::Export, Err(DataSubjectError::Database));
        });
        let mut counts = Vec::new();
        for (key, _, _, value) in snapshotter.snapshot().into_vec() {
            assert_eq!(key.key().name(), DATA_SUBJECT_REQUESTS_TOTAL);
            let labels: Vec<String> = key.key().labels().map(|l| l.value().to_owned()).collect();
            let DebugValue::Counter(count) = value else {
                panic!("not a counter");
            };
            counts.push((labels.join("/"), count));
        }
        assert_eq!(counts.len(), 8);
        let get = |name: &str| counts.iter().find(|(key, _)| key == name).map(|(_, c)| *c);
        assert_eq!(get("erasure/conflict"), Some(1));
        assert_eq!(get("export/failed"), Some(2));
        assert_eq!(get("erasure/accepted"), Some(0));
    }

    #[test]
    fn registering_again_keeps_recorded_counts() {
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            describe();
            let _ = record_intake(OperationKind::Export, Err(DataSubjectError::Database));
            describe();
        });
        let total: u64 = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, value)| match value {
                metrics_util::debugging::DebugValue::Counter(count)
                    if key.key().name() == DATA_SUBJECT_REQUESTS_TOTAL =>
                {
                    Some(count)
                }
                _ => None,
            })
            .sum();
        assert_eq!(total, 1);
    }
}
