# Canary manual promotion

No alert links this page. Use it when a release must go live although its canary analysis cannot
pass: the checks have no traffic in a quiet environment, or a known false signal blocks an urgent
fix. Two people agree on it first, and the reason goes into the incident or change log.

## Meaning

Flagger promotes a canary only after every metric check passed for `maxWeight / stepWeight`
intervals. `spec.skipAnalysis: true` on the Canary tells Flagger to promote the next revision
without checks. The chart does not set the field, so a person sets it for one release and removes
it right after.

## Impact

The new revision takes all traffic at once, with no automated rollback. A bad release then reaches
every user until someone rolls it back by hand.

## First checks

The Canary's state before you change it:

```promql triage id=canary-state expect=">= 0"
max by (name, namespace) (flagger_canary_status{namespace="<namespace>"})
```

```bash
kubectl -n <namespace> get canary <release>-api -o jsonpath='{.status.phase} {.status.lastAppliedSpec}{"\n"}'
kubectl -n <namespace> get events --field-selector involvedObject.kind=Canary --sort-by=.lastTimestamp
flux -n <namespace> get helmreleases
```

Confirm the failing check is the false signal you expect, and that the new image is the one you
mean to ship. If the HelmRelease has `spec.driftDetection.mode: enabled`, Flux reverts a hand
patch of the Canary; suspend that HelmRelease for the promotion and resume it afterwards.

## Fix

1. Set the field: `kubectl -n <namespace> patch canary <release>-api --type merge -p '{"spec":{"skipAnalysis":true}}'`.
2. Watch the promotion: `kubectl -n <namespace> get canary <release>-api -w` until the phase is
   `Succeeded`.
3. Remove the field again: `kubectl -n <namespace> patch canary <release>-api --type merge -p '{"spec":{"skipAnalysis":false}}'`.
   Every later release runs the analysis again.
4. Watch the error ratio and the p95 latency of the API for 30 minutes. Roll back with a Git revert
   if they rise.
5. Fix the reason the analysis could not pass, so the next release does not need this page.

## Escalation

Stop and page the product owner when the promoted release raises the error ratio. Escalate to the
platform owner when Flagger ignores `skipAnalysis` or the Canary stays in `Progressing`.
