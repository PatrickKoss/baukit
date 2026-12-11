# Feature flag flip

No alert links this page. Use it to change the value flagd serves for one flag: turn a kill switch
off during an incident, or roll a release flag forward or back. The `baukit-flags` skill covers
adding and deleting flags.

## Meaning

A product declares its flags in `flags.toml`. `baukit generate flags` writes the flagd flag file
from it, and the chart's `flags.config` value puts that file into the `<release>-flagd` ConfigMap.
flagd watches the file and serves the new value without a restart. The API and worker read it over
OFREP on the next evaluation; clients get it on their next OFREP refresh.

## Impact

Every request that evaluates the flag sees the new value within a minute of the ConfigMap update.
A kill switch flip turns a feature off for everyone at once. Values in browsers and apps change
only when they refresh, so a web page open since before the flip keeps the old value until then.

## First checks

What the services evaluate now, per variant and reason:

```promql triage id=flag-evaluations expect=">= 0"
sum by (key, variant, reason) (rate(baukit_feature_flag_evaluations_total{service="<service>", environment="<environment>"}[<window>]))
```

The value flagd holds:

```bash
kubectl -n <namespace> get configmap <release>-flagd -o jsonpath='{.data.flags\.json}'
kubectl -n <namespace> logs deploy/<release>-flagd --since=10m
```

A `reason` of `ERROR` means the services cannot reach flagd and serve the code default; flipping the
value then changes nothing until flagd answers.

## Fix

1. Change the flag's `value` in `flags.toml`. Never change `default` for a flip; that is the value
   the code falls back to when flagd is down.
2. Run `baukit generate flags` and commit `flags.toml` with the regenerated files.
3. Put the regenerated flagd file into the environment's `flags.config` value, in Git, and let Flux
   reconcile. During an incident, when the Git path is too slow, edit the ConfigMap with
   `kubectl -n <namespace> edit configmap <release>-flagd` and land the same change in Git within
   the hour, or the next reconcile reverts it.
4. Watch the `flag-evaluations` query until the new variant shows, then the error ratio and latency
   of the routes behind the flag.

## Escalation

Escalate to the flag's `owner` from `flags.toml` when the flip does not take effect within five
minutes, and to the platform owner when flagd does not start or the evaluations show `ERROR`.
