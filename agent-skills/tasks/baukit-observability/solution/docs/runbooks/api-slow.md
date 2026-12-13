# ApiSlow

## Meaning

One API request in a hundred has taken longer than one second for ten minutes.

## Impact

Customers wait for pages and may give up.

## First checks

The slowest share, as the alert reads it:

```promql triage id=latency expect="> 1"
histogram_quantile(0.99, sum by (le) (rate(http_request_duration_seconds_bucket{product="shop", environment="<environment>"}[5m])))
```

## Fix

Roll back the last release when the alert started with it.

## Escalation

Tell the owner of the API.
