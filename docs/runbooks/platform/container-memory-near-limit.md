# BaukitContainerMemoryNearLimit

## Meaning

A container has used more than 90 percent of its memory limit for 15 minutes. The value is the working set,
which leaves out page cache that the kernel can drop.

## Impact

The next peak ends in a kill by the kernel, see `container-oom-killed`. A Go or JVM process spends more and
more CPU on garbage collection before that.

## First checks

The alert's own signal first:

```promql triage id=memory-share expect="> 0.9"
max by (namespace, pod, container) (container_memory_working_set_bytes{container!=""}) / on (namespace, pod, container) max by (namespace, pod, container) (kube_pod_container_resource_limits{resource="memory"})
```

```bash
kubectl -n <namespace> top pod <pod> --containers
kubectl -n <namespace> get pod <pod> -o jsonpath='{.spec.containers[*].resources}'
```

```promql
max by (container) (container_memory_working_set_bytes{namespace="<namespace>", pod="<pod>", container!=""})
```

## Fix

- The use is flat and the process is healthy: raise the memory request and the limit together.
- The use grows day by day: look for a leak, an unbounded cache or a queue that does not drain.
- A build or browser pod fills its limit by design: label the pod `baukit.dev/memory-alerts: "off"`. The
  label also turns off `BaukitContainerOomKilled`.

## Escalation

Page the platform owner if the container belongs to a platform namespace and the use still grows.
