# Product histograms register their buckets

Baukit's recorder set buckets for four of its own histograms and for nothing else. Every other histogram
reached Prometheus as a summary with `quantile` labels, so an alert or a panel on `<metric>_bucket` had no
data. `baukit check observability` still accepted the query.

## What changed

| Before | Since 0.52.0 |
|---|---|
| A product cannot set buckets | `TelemetryBuilder::histogram_buckets(name, bounds)` does |
| `mcp_request_duration_seconds`, `mcp_authentication_policy_duration_seconds` and `mcp_tool_duration_seconds` are summaries | They are histograms with `HTTP_DURATION_BUCKETS`, and their `quantile` series are gone |
| `baukit check observability` accepts `_bucket` of every emitted histogram | It fails on `_bucket` of a histogram without a `.histogram_buckets(..)` call under `sources`, and on a `histogram` marker for one in a `metrics` list |
| `mcp_*` quantile panels need no exemplars | They need `"exemplar": true` on a target, like the other duration histograms |

- `TelemetryError` has a new variant, `InvalidHistogramBuckets`. `init` returns it for empty, unordered or
  infinite bounds, and for a metric that already has buckets.
- A histogram without buckets stays a summary. `_sum` and `_count` work as before.

## What to do

1. Find your histograms with `git grep 'histogram!'`. For each one that a dashboard or alert reads by
   `_bucket`, or that your metric list marks `histogram`, add its buckets in every process that records it,
   usually `api.rs` and `worker.rs`:

   ```rust
   TelemetryBuilder::new(identity)
       .histogram_buckets("shop_checkout_duration_seconds", &[0.1, 0.5, 1.0, 2.5, 10.0])
   ```

   Choose the bounds so that each alert threshold is one of them.
2. Replace queries on the `quantile` label of these metrics and of the `mcp_*` histograms with
   `histogram_quantile(0.95, sum by (le) (rate(<metric>_bucket[5m])))`.
3. Handle `TelemetryError::InvalidHistogramBuckets` if your code matches every variant. The compiler finds it.
4. Run `baukit check observability`.
