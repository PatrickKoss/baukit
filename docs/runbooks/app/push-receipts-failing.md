# BaukitPushReceiptsFailing

## Meaning

More than 10% of the push receipts the service settled in the last 15 minutes were rejections, for
15 minutes, with at least one receipt every 100 seconds. `push_receipts_total` counts one sample per
ticket that `poll_pending_receipts` settled. A ticket is a notification the provider accepted at send
time (`push_notifications_total{outcome="accepted"}`), so a rejection here is a failure the send-side
alert `BaukitPushDeliveryFailing` never sees. `token_dead` is an uninstalled app and does not count.

## Impact

Users miss notifications the product believes were sent. A rejected receipt is not retried.

## First checks

The alert's own signal first:

```promql triage id=receipt-rejection-ratio expect="> 0.1"
sum(rate(push_receipts_total{service="<service>", environment="<environment>", outcome="rejected"}[15m]))
/
sum(rate(push_receipts_total{service="<service>", environment="<environment>"}[15m]))
```

Receipt outcomes over time:

```promql
sum by (outcome) (rate(push_receipts_total{service="<service>", environment="<environment>"}[5m]))
```

Accepted sends over the same window, which the receipts trail by the poll delay:

```promql
sum (rate(push_notifications_total{service="<service>", environment="<environment>", outcome="accepted"}[5m]))
```

## Fix

- The receipt carries a `PushRejection`. Look up a sample ticket in the Expo push tool.
- `InvalidCredentials`: the APNs key or FCM credential in the Expo project is missing or expired.
- `MessageTooBig` or `MessageRateExceeded`: a product bug in the payload or the send rate. Check the
  release that started it.

## Escalation

Product team. Contact Expo support when its status page shows no incident.
