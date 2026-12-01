//! Sync metrics. Label values come from closed enums or table names fixed in code.

/// Counter of rows returned by merged pull pages.
pub const SYNC_PULL_ROWS_TOTAL: &str = "sync_pull_rows_total";
/// Counter of pushed mutations by `outcome`.
pub const SYNC_PUSH_MUTATIONS_TOTAL: &str = "sync_push_mutations_total";
/// Counter of push conflicts by `table`.
pub const SYNC_CONFLICTS_TOTAL: &str = "sync_conflicts_total";

/// What the server did with one pushed mutation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PushOutcome {
    /// The mutation was written.
    Applied,
    /// The mutation was already applied, so it was acknowledged without a write.
    Duplicate,
    /// A newer server version won and the mutation was not written.
    Conflict,
    /// The mutation failed validation or authorization.
    Rejected,
}

impl PushOutcome {
    const ALL: [Self; 4] = [
        Self::Applied,
        Self::Duplicate,
        Self::Conflict,
        Self::Rejected,
    ];

    /// The `outcome` label value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Duplicate => "duplicate",
            Self::Conflict => "conflict",
            Self::Rejected => "rejected",
        }
    }
}

/// Registers every sync metric family at zero so dashboards see them before the first push.
pub fn describe() {
    metrics::describe_counter!(SYNC_PULL_ROWS_TOTAL, "Rows returned by sync pull pages");
    metrics::counter!(SYNC_PULL_ROWS_TOTAL).increment(0);
    metrics::describe_counter!(
        SYNC_PUSH_MUTATIONS_TOTAL,
        "Pushed sync mutations by outcome"
    );
    for outcome in PushOutcome::ALL {
        metrics::counter!(SYNC_PUSH_MUTATIONS_TOTAL, "outcome" => outcome.as_str()).increment(0);
    }
    metrics::describe_counter!(SYNC_CONFLICTS_TOTAL, "Sync push conflicts by table");
}

/// Counts `rows` returned by one pull page.
pub(crate) fn record_pull_rows(rows: usize) {
    let rows = u64::try_from(rows).unwrap_or(u64::MAX);
    metrics::counter!(SYNC_PULL_ROWS_TOTAL).increment(rows);
}

/// A syncable table name fixed in code, used as the `table` label.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SyncTable(&'static str);

impl SyncTable {
    /// Names a syncable table. Pass a literal, never a name read from a request.
    #[must_use]
    pub const fn new(name: &'static str) -> Self {
        Self(name)
    }

    /// The table name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

/// Counts one pushed mutation. A [`PushOutcome::Conflict`] also counts under `table` and
/// logs a conflict line.
pub fn record_push_mutation(table: SyncTable, outcome: PushOutcome) {
    metrics::counter!(SYNC_PUSH_MUTATIONS_TOTAL, "outcome" => outcome.as_str()).increment(1);
    match outcome {
        PushOutcome::Conflict => {
            metrics::counter!(SYNC_CONFLICTS_TOTAL, "table" => table.as_str()).increment(1);
            tracing::info!(
                table = table.as_str(),
                outcome = outcome.as_str(),
                "sync push conflict"
            );
        }
        PushOutcome::Rejected => {
            tracing::info!(
                table = table.as_str(),
                outcome = outcome.as_str(),
                "sync push rejected"
            );
        }
        PushOutcome::Applied | PushOutcome::Duplicate => {}
    }
}

#[cfg(test)]
mod tests {
    use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};

    use super::*;

    type Counters = Vec<(String, Vec<(String, String)>, u64)>;

    /// Takes one snapshot; the debugging recorder resets counters on every read.
    fn counters(snapshotter: &Snapshotter) -> Counters {
        snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, value)| match value {
                DebugValue::Counter(count) => Some((
                    key.key().name().to_owned(),
                    key.key()
                        .labels()
                        .map(|label| (label.key().to_owned(), label.value().to_owned()))
                        .collect(),
                    count,
                )),
                _ => None,
            })
            .collect()
    }

    fn counter(counters: &Counters, name: &str, label: Option<(&str, &str)>) -> Option<u64> {
        let wanted: Vec<_> = label
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into_iter()
            .collect();
        counters
            .iter()
            .find(|(n, labels, _)| n == name && *labels == wanted)
            .map(|(_, _, count)| *count)
    }

    #[test]
    fn describe_registers_pull_and_push_families_at_zero() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, describe);
        let snapshot = counters(&snapshotter);
        assert_eq!(counter(&snapshot, SYNC_PULL_ROWS_TOTAL, None), Some(0));
        for outcome in ["applied", "duplicate", "conflict", "rejected"] {
            assert_eq!(
                counter(
                    &snapshot,
                    SYNC_PUSH_MUTATIONS_TOTAL,
                    Some(("outcome", outcome))
                ),
                Some(0),
                "{outcome}"
            );
        }
    }

    #[test]
    fn conflicts_count_per_table_and_pull_rows_add_up() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            record_push_mutation(SyncTable::new("notes"), PushOutcome::Applied);
            record_push_mutation(SyncTable::new("notes"), PushOutcome::Conflict);
            record_push_mutation(SyncTable::new("tags"), PushOutcome::Conflict);
            record_push_mutation(SyncTable::new("tags"), PushOutcome::Rejected);
            record_pull_rows(3);
            record_pull_rows(2);
        });
        let snapshot = counters(&snapshotter);
        assert_eq!(counter(&snapshot, SYNC_PULL_ROWS_TOTAL, None), Some(5));
        assert_eq!(
            counter(
                &snapshot,
                SYNC_PUSH_MUTATIONS_TOTAL,
                Some(("outcome", "conflict"))
            ),
            Some(2)
        );
        assert_eq!(
            counter(
                &snapshot,
                SYNC_PUSH_MUTATIONS_TOTAL,
                Some(("outcome", "rejected"))
            ),
            Some(1)
        );
        assert_eq!(
            counter(&snapshot, SYNC_CONFLICTS_TOTAL, Some(("table", "notes"))),
            Some(1)
        );
        assert_eq!(
            counter(&snapshot, SYNC_CONFLICTS_TOTAL, Some(("table", "tags"))),
            Some(1)
        );
    }

    #[test]
    fn registering_again_keeps_recorded_counts() {
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            describe();
            record_pull_rows(1);
            describe();
        });
        let total: u64 = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, value)| match value {
                metrics_util::debugging::DebugValue::Counter(count)
                    if key.key().name() == SYNC_PULL_ROWS_TOTAL =>
                {
                    Some(count)
                }
                _ => None,
            })
            .sum();
        assert_eq!(total, 1);
    }
}
