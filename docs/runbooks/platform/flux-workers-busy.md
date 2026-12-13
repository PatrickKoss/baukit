# BaukitFluxWorkersBusy

## Meaning

Every worker of one Flux controller has been busy for 10 minutes. The label `controller` names the kind, such
as `kustomization` or `helmrelease`. A Kustomization or HelmRelease holds its worker while it waits for health.

## Impact

Other objects of that kind stay in the queue. They show no error and no new revision. If the busy objects wait
for one that is in the queue, nothing moves until their timeouts end.

## First checks

The alert's own signal first:

```promql triage id=busy-workers expect=">= 1"
max by (pod, controller) (controller_runtime_active_workers{namespace="flux-system"} / on (namespace, pod, controller) controller_runtime_max_concurrent_reconciles{namespace="flux-system"})
```

```promql
max by (controller, name) (workqueue_depth{namespace="flux-system"})
```

```bash
flux get kustomizations -A | grep -i 'in progress'
flux get helmreleases -A | grep -i 'in progress'
kubectl -n flux-system get deploy -o yaml | grep -- --concurrent
```

## Fix

- A few objects wait on an unhealthy workload until their timeout: fix that workload. The message of the
  object in progress names it.
- The cluster has about as many Kustomizations as workers: raise `--concurrent` as `deploy/platform/README.md`
  describes under "Flux workers".
- The controller pod is short of memory or restarts: see `container-memory-near-limit` before you add workers.

## Escalation

Page the platform owner if a security fix waits in the queue for more than 30 minutes.
