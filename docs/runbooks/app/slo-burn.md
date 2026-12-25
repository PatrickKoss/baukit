# BaukitSloAvailabilityBurn and BaukitSloLatencyBurn

## Meaning

A product set its own objectives with the `slo:` values of the baukit-app chart, and one class of its
API routes spends that budget too fast. The alert name says which budget and which tier:

- `BaukitSloAvailabilityBurnFast` and `BaukitSloLatencyBurnFast` fire when the 5m and 1h windows
  both burn more than 14.4 times the allowed rate, for 2m. A 30-day budget is gone in about two days.
- `BaukitSloAvailabilityBurnSlow` and `BaukitSloLatencyBurnSlow` fire when the 30m and 6h windows
  both burn more than 6 times the allowed rate, for 15m.

Every alert needs at least 100 requests of the class in its long window, and at least 5 of them failed
or slower than the target. The `slo_class` label names
the route class; `default` covers every route. The description names the objective and, for latency,
the target in seconds.

## Impact

Availability: users of the class get server errors. Latency: users of the class wait longer than the
product promised on more requests than the objective allows.

## First checks

Which classes burn their availability budget fastest:

```promql triage id=availability-burn-1h expect="> 14.4"
max by (slo_class) (baukit:http_requests_5xx:slo_burn_rate1h{service="<service>", environment="<environment>"})
```

The alert's own signal, for the class it names:

```promql
baukit:http_requests_5xx:slo_burn_rate1h{service="<service>", environment="<environment>", slo_class="<slo_class>"}
```

```promql
baukit:http_request_latency:slo_burn_rate1h{service="<service>", environment="<environment>", slo_class="<slo_class>"}
```

Which routes fail or run slow. Use the routes regex of the class from the release values:

```promql
sum by (route, status) (rate(http_requests_total{service="<service>", environment="<environment>", status=~"5.."}[5m]))
```

```promql
histogram_quantile(0.95, sum by (route, le) (rate(http_request_duration_seconds_bucket{service="<service>", environment="<environment>"}[5m])))
```

During a canary, compare the tracks with `sum by (rollout) (...)` on the same queries.

## Fix

- A deploy started it: roll back, or let Flagger abort the canary.
- One route: follow its traces in Tempo from the p95 panel's exemplars and fix the slow or failing call.
- Every route: follow `BaukitHighErrorBudgetBurnFast` or `BaukitLatencyBudgetBurnTicket`, which
  cover shared causes such as the database pool.
- The objective is wrong for the class: change `slo.routeClasses` in the release values.

## Escalation

The fast tier pages the product's on-call. The slow tier is a ticket handled the same day.
