use std::collections::BTreeMap;

use crate::value::{TraceMap, TraceValue};

/// One protocol step before the sink stamps its `seq` and `clock`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceRecord {
    pub model: String,
    pub node: String,
    pub event: String,
    pub vc: Option<BTreeMap<String, u64>>,
    pub args: TraceMap,
    pub state: TraceMap,
}

impl TraceRecord {
    #[must_use]
    pub fn new(
        model: impl Into<String>,
        node: impl Into<String>,
        event: impl Into<String>,
    ) -> Self {
        Self {
            model: model.into(),
            node: node.into(),
            event: event.into(),
            vc: None,
            args: TraceMap::new(),
            state: TraceMap::new(),
        }
    }

    #[must_use]
    pub fn arg(mut self, key: impl Into<String>, value: impl Into<TraceValue>) -> Self {
        self.args.insert(key, value);
        self
    }

    #[must_use]
    pub fn state(mut self, key: impl Into<String>, value: impl Into<TraceValue>) -> Self {
        self.state.insert(key, value);
        self
    }

    /// Sets the vector clock for a cross-process trace.
    #[must_use]
    pub fn with_vc<K: Into<String>>(mut self, vc: impl IntoIterator<Item = (K, u64)>) -> Self {
        self.vc = Some(
            vc.into_iter()
                .map(|(node, time)| (node.into(), time))
                .collect(),
        );
        self
    }
}
