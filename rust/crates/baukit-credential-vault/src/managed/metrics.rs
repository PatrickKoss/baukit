//! Labels name the ring from code or configuration, a key version and a fixed word.

use std::{collections::BTreeMap, time::Duration};

use baukit_telemetry::MetricLabel;

use super::{KeyChangeKind, RingName};

/// Gauge of the time since the ring's active key became active.
pub const DATA_KEY_AGE_SECONDS: &str = "data_key_age_seconds";
/// Gauge of the time since the current root key wraps the ring's data keys.
pub const DATA_KEY_ROOT_KEY_AGE_SECONDS: &str = "data_key_root_key_age_seconds";
/// Gauge of how long the most delayed step of the ring's rotation is past its due time.
pub const DATA_KEY_ROTATION_OVERDUE_SECONDS: &str = "data_key_rotation_overdue_seconds";
/// Gauge of the rows that each key version seals.
pub const DATA_KEY_ROWS: &str = "data_key_rows";
/// Counter of the changes of data keys by `change`.
pub const DATA_KEY_STATE_CHANGES_TOTAL: &str = "data_key_state_changes_total";
/// Gauge of the data keys that neither root key opens.
pub const DATA_KEY_UNOPENABLE_KEYS: &str = "data_key_unopenable_keys";
/// Gauge of the rows that the last reseal could not open.
pub const DATA_KEY_UNOPENABLE_ROWS: &str = "data_key_unopenable_rows";

fn label(ring: &RingName) -> MetricLabel {
    MetricLabel::bounded(ring.as_str().to_owned())
}

pub(crate) fn describe(ring: &RingName) {
    metrics::describe_gauge!(
        DATA_KEY_AGE_SECONDS,
        metrics::Unit::Seconds,
        "Time since the active data key of the ring became active"
    );
    metrics::describe_gauge!(
        DATA_KEY_ROOT_KEY_AGE_SECONDS,
        metrics::Unit::Seconds,
        "Time since the current root key wraps the data keys of the ring"
    );
    metrics::describe_gauge!(
        DATA_KEY_ROTATION_OVERDUE_SECONDS,
        metrics::Unit::Seconds,
        "How long the most delayed step of the key rotation is past its due time"
    );
    metrics::describe_gauge!(DATA_KEY_ROWS, "Rows sealed by each data key version");
    metrics::describe_counter!(DATA_KEY_STATE_CHANGES_TOTAL, "Changes of data keys by kind");
    metrics::describe_gauge!(
        DATA_KEY_UNOPENABLE_KEYS,
        "Data keys that neither the current nor the previous root key opens"
    );
    metrics::describe_gauge!(
        DATA_KEY_UNOPENABLE_ROWS,
        "Rows that the last reseal could not open"
    );
    let ring = label(ring);
    for kind in KeyChangeKind::ALL {
        metrics::counter!(DATA_KEY_STATE_CHANGES_TOTAL, "ring" => ring.as_label(), "change" => kind.as_str())
            .increment(0);
    }
}

pub(crate) fn age(ring: &RingName, active: Duration) {
    metrics::gauge!(DATA_KEY_AGE_SECONDS, "ring" => label(ring).as_label())
        .set(active.as_secs_f64());
}

pub(crate) fn root_key_age(ring: &RingName, age: Duration) {
    metrics::gauge!(DATA_KEY_ROOT_KEY_AGE_SECONDS, "ring" => label(ring).as_label())
        .set(age.as_secs_f64());
}

pub(crate) fn overdue(ring: &RingName, overdue: Duration) {
    metrics::gauge!(DATA_KEY_ROTATION_OVERDUE_SECONDS, "ring" => label(ring).as_label())
        .set(overdue.as_secs_f64());
}

pub(crate) fn rows(ring: &RingName, counts: &BTreeMap<i32, u64>) {
    let ring = label(ring);
    for (version, rows) in counts {
        let version = MetricLabel::bounded(version.to_string());
        metrics::gauge!(DATA_KEY_ROWS, "ring" => ring.as_label(), "version" => version.as_label())
            .set(gauge_value(*rows));
    }
}

pub(crate) fn changed(ring: &RingName, kind: KeyChangeKind) {
    metrics::counter!(DATA_KEY_STATE_CHANGES_TOTAL, "ring" => label(ring).as_label(), "change" => kind.as_str())
        .increment(1);
}

pub(crate) fn unopenable_keys(ring: &RingName, count: usize) {
    metrics::gauge!(DATA_KEY_UNOPENABLE_KEYS, "ring" => label(ring).as_label())
        .set(gauge_value(u64::try_from(count).unwrap_or(u64::MAX)));
}

pub(crate) fn unopenable_rows(ring: &RingName, count: u64) {
    metrics::gauge!(DATA_KEY_UNOPENABLE_ROWS, "ring" => label(ring).as_label())
        .set(gauge_value(count));
}

/// A gauge is exact up to `u32::MAX`, far above any number of rows that calls for an alert.
fn gauge_value(count: u64) -> f64 {
    f64::from(u32::try_from(count).unwrap_or(u32::MAX))
}
