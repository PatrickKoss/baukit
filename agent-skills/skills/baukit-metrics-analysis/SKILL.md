---
name: baukit-metrics-analysis
description: Break a Baukit service's Prometheus metrics down with RED (rate, errors, duration) and USE (utilization, saturation, errors), read SLO burn rates, and compare the window with the same window last week, all through `baukit observe`. Use when an alert names a metric, when someone asks whether a service is healthy or slower than usual, or when triage needs to tell load from a fault.
---

# Analyse the metrics of a service

The output answers three questions with numbers: what got worse, where (route, job kind, destination, instance), and whether it differs from the same window last week. Every query runs through `baukit observe`, so it is read-only, capped at 50 series and logged in `.observe/evidence.ndjson`.

## Run a PromQL query

Runbook triage blocks come first (`baukit observe triage --alert NAME`). For anything else, write a `triage` block into a scratch directory and run it by id:

````markdown
<!-- .observe/queries/red.md -->
```promql triage id=errors-by-route
sum by (route, status) (rate(http_requests_total{service="<service>", environment="<environment>", status=~"5.."}[<window>]))
```

```promql triage id=errors-by-route-last-week
sum by (route, status) (rate(http_requests_total{service="<service>", environment="<environment>", status=~"5.."}[<window>] offset 1w))
```
````

```sh
baukit observe query --runbooks docs/runbooks --runbooks .observe/queries --template errors-by-route --set service=api --set environment=production --set window=1h
```

`query` fills only the placeholders you pass with `--set`, so pass `window` too. Ids are global across the directories; pick ones the runbooks do not use. Metric names come from `docs/platform/telemetry-spec.md` in the Baukit checkout and from the product's own instrumentation; a name that is in neither returns `no value`.

## RED for request paths

| Signal | PromQL |
|---|---|
| Rate | `sum by (route) (rate(http_requests_total{service="<service>", environment="<environment>"}[<window>]))` |
| Errors | `sum by (route, status) (rate(http_requests_total{service="<service>", environment="<environment>", status=~"5.."}[<window>]))` |
| Error ratio | `baukit:http_requests_5xx:ratio5m{service="<service>", environment="<environment>"}` |
| Duration p95 | `histogram_quantile(0.95, sum by (le, route) (rate(http_request_duration_seconds_bucket{service="<service>", environment="<environment>"}[<window>])))` |
| Worker jobs | `sum by (job_kind, outcome) (rate(worker_job_runs_total{service="<service>", environment="<environment>"}[<window>]))` |
| Egress | `sum by (destination, outcome) (rate(egress_requests_total{service="<service>", environment="<environment>"}[<window>]))` |

## USE for resources

| Resource | Utilization | Saturation | Errors |
|---|---|---|---|
| Database pool | `db_pool_connections_in_use / db_pool_connections_max` | `db_pool_acquire_timeouts_total` rate | query errors in the logs |
| Worker queue | running jobs | `worker_queue_oldest_age_seconds` | `worker_job_runs_total{outcome="failed"}` |
| Pod CPU | `rate(container_cpu_usage_seconds_total[<window>])` against the limit | `container_cpu_cfs_throttled_periods_total` rate | restarts (`kube_pod_container_status_restarts_total`) |
| Pod memory | `container_memory_working_set_bytes` against the limit | | `OOMKilled` in `kube_pod_container_status_last_terminated_reason` |

Check each runbook's own blocks for the exact labels; `database-pool-saturated.md` has `pool-usage`, for example. Reuse a runbook id instead of writing a second block for the same question.

## Burn rate

The recording rules in `deploy/observability/recording-rules/` compute `baukit:http_requests_5xx:error_budget_burn_rate5m`, `...30m`, `...1h`, `...6h`, `...1d` and `...3d`, and `baukit:http_request_latency:error_budget_burn_rate1d` and `...3d`. A burn rate of 1 spends the budget exactly over the SLO period. The fast alert fires at 14.4 over an hour (2% of a 30-day budget gone), the slow one at 6 over six hours.

- Read the long and the short window together. A high 1h rate with a low 5m rate means the burn stopped.
- Spent budget: burn rate times window length divided by the SLO period.

## Compare with last week

Add `offset 1w` inside the range selector (`[<window>] offset 1w`) for the same window a week earlier, as a second block. Then decide:

- the signal is new on one route, job kind or destination while the rest match last week: a fault there;
- every series rose with the request rate: load, so check saturation before blaming code;
- the series is missing last week too: a new route or a renamed label, not a regression.

Report the two numbers side by side, never only a percentage.

## Verify

- Every claim names the block id and the number it printed.
- Fault or load is decided by a comparison, not by the size of a number alone.
- No query used `--raw` or ran outside `baukit observe`.

The `evals/` directory holds a recorded case that the nightly `skill-evals` step replays through `baukit observe`.
