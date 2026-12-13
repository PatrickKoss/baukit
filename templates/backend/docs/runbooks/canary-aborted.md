# Canary aborted

No alert links this page. Use it when Flagger rolled a canary back: the Canary shows `Failed`, the
deploy pipeline reports a failed rollout, or `flagger_canary_status` is `2`.

## Meaning

Flagger shifted part of the traffic to the new API revision, and one of the Canary's metric checks
failed more often than `canary.analysis.threshold` allows. The chart's checks are the error-budget
burn rate, the 5xx percentage and the p95 latency of the canary pods. Flagger then routed all
traffic back to the primary, scaled the canary to zero and set the Canary to `Failed`.

## Impact

Users are back on the previous revision. While the analysis ran, up to `canary.analysis.maxWeight`
percent of requests reached the failing revision. The new release is not live, and Flux keeps
trying it on every reconcile until the release in Git changes.

## First checks

Canaries that failed in the namespace (`2` is failed, `1` succeeded, `0` running):

```promql triage id=canary-failed expect="== 2"
max by (exported_namespace, name) (flagger_canary_status{exported_namespace="<namespace>"})
```

Which check failed, and the error ratio the canary pods served:

```bash
kubectl -n <namespace> get canary
kubectl -n <namespace> describe canary <release>-api
kubectl -n <namespace> get events --field-selector involvedObject.kind=Canary --sort-by=.lastTimestamp
```

The events name the metric and the value, such as `Halt advancement no values found for metric
error-percent` or `Rolling back <release>-api failed checks threshold reached 5`.

```promql
100 * (sum(rate(http_requests_total{namespace="<namespace>", status=~"5..", pod=~"<release>-api-[a-z0-9]+-[a-z0-9]+"}[5m])) or on() vector(0))
  / (sum(rate(http_requests_total{namespace="<namespace>", pod=~"<release>-api-[a-z0-9]+-[a-z0-9]+"}[5m])) > 0)
```

`no values found` means the canary pods served no traffic or Prometheus did not scrape them, not
that the release is bad. Check the ServiceMonitor before you blame the code, and whether anything
sends requests to the canary. The chart's `canary.traffic.enabled` does, and the log of
`<release>-loadtester` shows how the canary answered.

`pre-rollout check traffic-before-rollout failed` means the canary answered at least one of the
loadtester's requests with something other than 2xx, or refused it. Users got no request to this
revision. The loadtester's log lists the status codes. `canary.traffic.path` must exist on the API and
answer without a login.

## Fix

- The release is bad: revert or fix it in Git. Flagger starts a new analysis when the Deployment's
  pod template changes. Do not delete the Canary to force the release through.
- The check had no data: fix the scrape or the load the analysis needs, then trigger a new
  analysis with a change to the release in Git.
- The release is good and the check is wrong for this one release: follow
  [Promote a canary by hand](../canary-manual-promotion.md), with a second person's approval.

## Escalation

Escalate to the product owner when the same release fails twice and nobody can name the failing
check, and to the platform owner when Flagger events show a provider or Gateway error.
