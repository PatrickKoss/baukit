# BaukitAlertmanagerNotDelivering

## Meaning

Alertmanager made no successful delivery to a receiver whose name ends in `heartbeat` in 10 minutes. `Watchdog`
always fires and its route repeats every minute, so there is always something to deliver.

## Impact

Alerts may reach nobody. This alert goes through the same Alertmanager, so it arrives only while another
receiver still works. The external heartbeat service behind that receiver is the second path, see `watchdog`.

## First checks

The alert's own signal first:

```promql triage id=heartbeat-deliveries expect="< 1"
(sum(increase(alertmanager_notifications_total{receiver_name=~".*heartbeat"}[<window>])) - (sum(increase(alertmanager_notifications_failed_total{receiver_name=~".*heartbeat"}[<window>])) or vector(0))) or vector(0)
```

```promql
sum by (receiver_name, integration, reason) (increase(alertmanager_notifications_failed_total[15m]))
ALERTS{alertname="Watchdog"}
```

```bash
kubectl -n observability get pods -l app.kubernetes.io/name=alertmanager
kubectl -n observability logs -l app.kubernetes.io/name=alertmanager -c alertmanager --since=30m | grep -i notify
```

## Fix

- Failures with reason `clientError`: the receiver's URL or token is wrong. Fix it in the Secret
  `alertmanager-routing`.
- Failures with reason `serverError` or `contextDeadlineExceeded`: the receiving service is down, or no
  NetworkPolicy opens the way to it.
- No failures and no deliveries: `Watchdog` does not reach Alertmanager. Check that Prometheus evaluates
  rules (`prometheus-rule-evaluation-failures`) and that the Alertmanager pod runs.
- No series at all: `alertmanager.enableFeatures` in the chart values lacks `receiver-name-in-metrics`, or the `Watchdog` route
  does not use a receiver whose name ends in `heartbeat`.

## Escalation

Page the platform owner at once, on a path that does not use Alertmanager.
