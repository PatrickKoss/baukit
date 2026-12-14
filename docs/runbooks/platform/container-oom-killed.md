# BaukitContainerOomKilled

## Meaning

The kernel killed a container at its memory limit. The alert clears 15 minutes after the last restart. A
container that does not restart, as in a Job's pod, keeps it firing until the pod is gone.

## Impact

Requests and work in progress in that container are lost. A container that reaches its limit at every start
never becomes ready.

## First checks

The alert's own signal first:

```promql triage id=oom-killed expect="> 0"
max by (namespace, pod, container) (kube_pod_container_status_last_terminated_reason{reason="OOMKilled"} or kube_pod_container_status_terminated_reason{reason="OOMKilled"})
```

```bash
kubectl -n <namespace> describe pod <pod>
kubectl -n <namespace> logs <pod> -c <container> --previous --tail=100
```

```promql
max by (container) (container_memory_working_set_bytes{namespace="<namespace>", pod="<pod>", container!=""})
```

A kill between two scrapes does not show in the last query, so a low value does not rule out a short peak.

## Fix

- Memory climbs without a pause until the kill: the process leaks. Restarting buys time, the fix is in the
  program.
- Memory jumps with one request or batch: bound that work, or raise the request and the limit together. The
  platform wants them equal.
- The process sizes itself from the node and not from its limit: set the runtime's own limit, such as
  `GOMEMLIMIT` or the JVM's `MaxRAMPercentage`.
- A build or browser pod uses all the memory it gets by design: label the pod `baukit.dev/memory-alerts: "off"`.
  The label also turns off `BaukitContainerMemoryNearLimit`.

## Escalation

Page the platform owner if the container belongs to a platform namespace and restarts more than three times
in an hour.
