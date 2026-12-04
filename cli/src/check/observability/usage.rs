use std::collections::{BTreeMap, BTreeSet};

use super::promql::base_metric;

/// Which metrics the dashboards and alerts of a repository query.
#[derive(Debug, Default)]
pub struct Usage {
    queried: BTreeSet<String>,
    /// The metrics each recording rule reads.
    recordings: BTreeMap<String, BTreeSet<String>>,
}

impl Usage {
    /// Adds the metrics a dashboard panel or an alert queries.
    pub fn add_query(&mut self, references: BTreeSet<String>) {
        self.queried.extend(references);
    }

    pub fn add_recording(&mut self, name: &str, references: BTreeSet<String>) {
        self.recordings
            .entry(name.to_owned())
            .or_default()
            .extend(references);
    }

    pub fn merge(&mut self, other: Self) {
        self.add_query(other.queried);
        for (name, references) in other.recordings {
            self.add_recording(&name, references);
        }
    }

    /// Queried metrics, also through recording rules whose result is queried. A histogram series
    /// counts for its histogram.
    pub fn used_metrics(&self) -> BTreeSet<&str> {
        let mut used = BTreeSet::new();
        let mut pending: Vec<&str> = self.queried.iter().map(String::as_str).collect();
        while let Some(name) = pending.pop() {
            if !used.insert(name) {
                continue;
            }
            pending.push(base_metric(name));
            pending.extend(
                self.recordings
                    .get(name)
                    .into_iter()
                    .flatten()
                    .map(String::as_str),
            );
        }
        used
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_recording_rule_counts_only_when_its_result_is_queried() {
        let mut usage = Usage::default();
        usage.add_query(names(&["shop:ratio", "shop_latency_seconds_bucket"]));
        usage.add_recording("shop:ratio", names(&["shop:orders"]));
        usage.add_recording("shop:orders", names(&["shop_orders_total"]));
        usage.add_recording("shop:refunds", names(&["shop_refunds_total"]));
        let used = usage.used_metrics();
        assert!(used.contains("shop_orders_total"));
        assert!(used.contains("shop_latency_seconds"));
        assert!(!used.contains("shop_refunds_total"));
    }
}
