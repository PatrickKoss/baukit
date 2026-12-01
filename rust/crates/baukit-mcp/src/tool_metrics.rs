//! Tool call counter and duration. The `tool` label is a catalog name fixed at startup.

use baukit_telemetry::MetricLabel;
use std::time::Duration;

use crate::ScopedTool;

/// Counter of tool calls by `tool` and `outcome`.
pub const MCP_TOOL_CALLS_TOTAL: &str = "mcp_tool_calls_total";
/// Histogram of tool call durations in seconds by `tool`.
pub const MCP_TOOL_DURATION_SECONDS: &str = "mcp_tool_duration_seconds";

/// The `tool` label of calls naming no catalog tool.
const UNKNOWN_TOOL: &str = "unknown";

/// How one tool call ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ToolOutcome {
    Success,
    Error,
    Denied,
    Unknown,
}

impl ToolOutcome {
    const KNOWN_TOOL: [Self; 3] = [Self::Success, Self::Error, Self::Denied];

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Error => "error",
            Self::Denied => "denied",
            Self::Unknown => "unknown_tool",
        }
    }
}

/// Registers the call counter at zero and an empty histogram for every catalog tool.
pub(crate) fn register(definitions: &[ScopedTool]) {
    metrics::describe_counter!(MCP_TOOL_CALLS_TOTAL, "MCP tool calls by tool and outcome");
    metrics::describe_histogram!(
        MCP_TOOL_DURATION_SECONDS,
        metrics::Unit::Seconds,
        "MCP tool call duration by tool"
    );
    for definition in definitions {
        for outcome in ToolOutcome::KNOWN_TOOL {
            metrics::counter!(MCP_TOOL_CALLS_TOTAL, "tool" => tool_label(definition).as_label(), "outcome" => outcome.as_str())
                .increment(0);
        }
        let _registered = metrics::histogram!(MCP_TOOL_DURATION_SECONDS, "tool" => tool_label(definition).as_label());
    }
    metrics::counter!(MCP_TOOL_CALLS_TOTAL, "tool" => UNKNOWN_TOOL, "outcome" => ToolOutcome::Unknown.as_str())
        .increment(0);
}

/// Catalog names are bounded by the catalog the server was built with.
fn tool_label(tool: &ScopedTool) -> MetricLabel {
    MetricLabel::bounded(tool.name.clone())
}

/// Counts a call that named no catalog tool.
pub(crate) fn record_unknown() {
    metrics::counter!(MCP_TOOL_CALLS_TOTAL, "tool" => UNKNOWN_TOOL, "outcome" => ToolOutcome::Unknown.as_str())
        .increment(1);
    tracing::info!(outcome = ToolOutcome::Unknown.as_str(), "mcp tool call");
}

/// Counts one call of a catalog tool and logs its line. A denied call records no duration.
pub(crate) fn record(tool: &ScopedTool, outcome: ToolOutcome, elapsed: Option<Duration>) {
    metrics::counter!(MCP_TOOL_CALLS_TOTAL, "tool" => tool_label(tool).as_label(), "outcome" => outcome.as_str())
        .increment(1);
    let duration_ms = elapsed.map(|elapsed| elapsed.as_secs_f64() * 1000.0);
    if let Some(elapsed) = elapsed {
        metrics::histogram!(MCP_TOOL_DURATION_SECONDS, "tool" => tool_label(tool).as_label())
            .record(elapsed.as_secs_f64());
    }
    tracing::info!(
        tool = tool.name.as_str(),
        outcome = outcome.as_str(),
        duration_ms,
        "mcp tool call"
    );
}

#[cfg(test)]
mod tests {
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};
    use serde_json::json;

    use super::*;

    fn tool(name: &str) -> ScopedTool {
        ScopedTool {
            name: name.into(),
            description: "test tool".into(),
            input_schema: json!({"type": "object"}),
            output_schema: None,
            required_scopes: Vec::new(),
            read_only: true,
            annotations: Default::default(),
        }
    }

    #[test]
    fn catalog_tools_are_registered_and_calls_count_by_outcome() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let read = tool("read_account");
        metrics::with_local_recorder(&recorder, || {
            register(std::slice::from_ref(&read));
            record(&read, ToolOutcome::Success, Some(Duration::from_millis(20)));
            record(&read, ToolOutcome::Denied, None);
            record_unknown();
        });
        let mut counts = Vec::new();
        let mut durations = Vec::new();
        for (key, _, _, value) in snapshotter.snapshot().into_vec() {
            let labels: Vec<String> = key.key().labels().map(|l| l.value().to_owned()).collect();
            match value {
                DebugValue::Counter(count) if key.key().name() == MCP_TOOL_CALLS_TOTAL => {
                    counts.push((labels.join("/"), count));
                }
                DebugValue::Histogram(values) if key.key().name() == MCP_TOOL_DURATION_SECONDS => {
                    durations.push((labels.join("/"), values.len()));
                }
                other => panic!("unexpected {:?} {other:?}", key.key()),
            }
        }
        counts.sort();
        assert_eq!(
            counts,
            vec![
                ("read_account/denied".to_owned(), 1),
                ("read_account/error".to_owned(), 0),
                ("read_account/success".to_owned(), 1),
                ("unknown/unknown_tool".to_owned(), 1),
            ]
        );
        assert_eq!(durations, vec![("read_account".to_owned(), 1)]);
    }

    #[test]
    fn registering_again_keeps_recorded_counts() {
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            register(&[]);
            record_unknown();
            register(&[]);
        });
        let total: u64 = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, value)| match value {
                metrics_util::debugging::DebugValue::Counter(count)
                    if key.key().name() == MCP_TOOL_CALLS_TOTAL =>
                {
                    Some(count)
                }
                _ => None,
            })
            .sum();
        assert_eq!(total, 1);
    }
}
