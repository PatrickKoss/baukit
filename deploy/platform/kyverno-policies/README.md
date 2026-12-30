# Kyverno policies

The baukit policy library. It needs the `kyverno` base installed first (CRDs and controllers) and a
ConfigMap `kyverno/baukit-registry-allowlist` that the overlay owns. Its `registries` key holds one
image prefix per line, for example `ghcr.io/`. Without it every image fails the registry policies,
so a tenant namespace admits no Pods. An image without a registry host (`redis:8`, `rancher/klipper-lb`)
is checked as `docker.io/library/redis:8` or `docker.io/rancher/klipper-lb`, the way the container
runtime resolves it.

All policies use the Kyverno 1.20 CEL types (`ValidatingPolicy`, `ImageValidatingPolicy`,
`GeneratingPolicy`, `MutatingPolicy`). Tenant namespaces are the ones labelled `baukit.dev/tenant=true`; include
`../components/tenant` in the namespace's kustomization to get that label and the PSA labels.

| Policy | Applies to | Mode |
|---|---|---|
| `require-container-resources` | all Pods | Audit |
| `disallow-latest-image-tag` | all Pods | Audit |
| `protect-operations-ports` | public Services, Ingresses, HTTPRoutes | Audit |
| `restrict-image-registries` | Pods outside tenants | Audit |
| `restrict-image-registries-tenants` | tenant Pods | Deny |
| `require-image-digest` | tenants labelled `baukit.dev/environment=production` | Deny |
| `require-probes` | tenant Deployments and StatefulSets | Deny |
| `require-baukit-labels` | tenant workloads | Deny |
| `disallow-default-namespace` | all workloads, Ingresses and HTTPRoutes | Deny |
| `restrict-service-external-ips` | all Services | Deny |
| `restrict-loadbalancer-and-nodeport` | all Services | Deny |
| `unique-ingress-host-and-path` | all Ingresses: no host and path of another Ingress, no host of another namespace's HTTPRoute | Deny |
| `disallow-sa-token-automount` | tenant Pods | Deny |
| `restrict-wildcard-rbac` | Roles and ClusterRoles outside system namespaces | Audit |
| `restrict-cluster-admin-binding` | all bindings to `cluster-admin` | Deny |
| `require-psa-labels` | Namespaces | Deny |
| `restrict-netpol-wildcards` | tenant NetworkPolicies | Deny |
| `flux-tenant-alert-sources` | tenant Flux Alerts and Receivers: event sources and resources only in the same namespace (notification-controller runs without `--no-cross-namespace-refs`) | Deny |
| `flux-tenant-service-account` | tenant Flux Kustomizations and HelmReleases | Deny |
| `restrict-tenant-http-routes` | tenant HTTPRoutes: parent is the product Gateway `traefik/<namespace>` with a `sectionName`, own hostnames without wildcard, backends and mirrors only to Services in the same namespace, no `backendRequest` timeout, `request` timeout above 0s and at most 60s, extensions only to a Middleware | Deny |
| `restrict-tenant-certificate-names` | tenant Certificates: only listener hostnames of the product Gateway `traefik/<namespace>` and Service names `<service>.<namespace>.svc`, no wildcard, IP address or other name, no CA from a cluster-wide issuer; only cert-manager sends a CertificateRequest | Deny |
| `restrict-tenant-client-certificates` | tenant Certificates and CertificateRequests: client certificates come only from ClusterIssuer `redis-ca`, with the namespace as common name, client usages, no other name and a `duration` of at most 168h; only cert-manager sends requests to it | Deny |
| `restrict-tenant-metric-templates` | tenant MetricTemplates: only the prometheus provider at `tenant-metrics-proxy` in the same namespace | Deny |
| `restrict-tenant-canaries` | tenant Canaries: provider `gatewayapi:v1` on the product Gateway `traefik/<namespace>`, no inline metric query, no MetricTemplate from another namespace, no webhook URL and no AlertProvider outside the Canary's namespace, no single-instance Deployment as target | Deny |
| `protect-tenant-metrics-proxy` | tenant objects named `tenant-metrics-proxy*` or labelled `app.kubernetes.io/name=tenant-metrics-proxy`, exec, attach and ephemeral containers on its pods; only platform Flux, `system:masters`, nodes and kube-system controllers | Deny |
| `verify-baukit-images` | tenant Pods with `ghcr.io/patrickkoss/*` images: digest pin and a cosign signature from the product key | Deny |
| `generate-tenant-defaults` | tenant Namespaces | generates, synchronized |
| `copy-database-credentials` | `DatabaseRole`s in `postgres` with `baukit.dev/credentials-namespace`, empty `platform-db-*-app` and `platform-db-*-migrate` Secrets and the ConfigMap of `resync-database-credentials`: copies the app login that expires last, or the migration login, into the tenant's Secret. `*-owner` still works until every database has moved | mutates existing |
| `copy-database-certificate` | `DatabaseRole`s `*-direct` in `postgres` with `baukit.dev/credentials-namespace`, empty `platform-db-*-direct` Secrets and the ConfigMap of `resync-database-credentials`: copies a renewed client certificate into the tenant's Secret | mutates existing |
| `protect-platform-database-credentials` | Secrets, Roles and RoleBindings named `platform-db-*` in tenants: only platform Flux, `system:masters` and kube-system controllers create or delete them, and only Kyverno writes the password | Deny |
| `resync-database-credentials` | ConfigMaps `platform-db-*` in `postgres`: changes a value every hour, which repeats a copy that Kyverno missed | mutates existing |
| `restrict-tenant-container-max` | Namespaces: the `baukit.dev/container-max-memory` annotation is a quantity between 256Mi and 8Gi, and a namespace's own service accounts cannot change it | Deny |
| `require-emptydir-sizelimit` | tenant Pods: every `emptyDir` sets `sizeLimit` | Deny |
| `require-ephemeral-storage` | tenant Pods: every container requests and limits `ephemeral-storage` | Deny |
| `require-memory-limit-equals-request` | all Pods: memory limit equals the request, no CPU limit | Audit |
| `require-pdb-for-replicated` | replicated tenant Deployments and StatefulSets: a PDB selects their pods | Audit, background off |
| `require-topology-spread` | replicated tenant Deployments and StatefulSets: a `kubernetes.io/hostname` spread that selects their pods | Deny |
| `validate-pdb` | all PDBs: `maxUnavailable` above zero, `minAvailable` below the replicas, `unhealthyPodEvictionPolicy: AlwaysAllow`, which a PDB from the CNPG operator may leave unset | Deny |
| `validate-hpa` | tenant HPAs and the workloads they target: `spec.replicas` neither server-side applied nor changed outside the scale subresource except by Flagger, `minReplicas` at least 1, no HPA on a single-instance Deployment | Deny |
| `require-startup-probe` | tenant Pods: a liveness probe needs a startup probe and differs from the readiness probe | Deny |
| `require-graceful-shutdown` | tenant Deployments, StatefulSets, DaemonSets: grace period covers the `preStop` sleep plus 20 s; containers with ports behind a Service sleep in `preStop` | Deny |
| `require-priorityclass` | all Pods: `platform-critical`, `platform-standard`, `platform-batch`, `tenant-standard`, a class from `kyverno/baukit-priority-classes`, or a system class in `kube-system` | Audit |
| `require-priorityclass-production` | Pods in production tenants: `tenant-standard` (`platform-standard` only for `tenant-metrics-proxy`) | Deny |
| `validate-rollout` | tenant Deployments, StatefulSets, DaemonSets: `revisionHistoryLimit` at most 5, selector matches the template, RollingUpdate that never takes every pod down, or `Recreate` with at most one replica for a Deployment annotated `baukit.dev/single-instance` | Deny |
| `validate-jobs` | tenant Jobs and CronJobs: `ttlSecondsAfterFinished`, `backoffLimit`, `startingDeadlineSeconds`, `concurrencyPolicy` Forbid or Replace | Deny |
| `prevent-bare-pods` | tenant Pods without a controller owner (autogen off) | Deny |
| `require-pod-antiaffinity` | replicated StatefulSets: a hostname anti-affinity term that selects their pods | Audit, background off |
| `require-readonly-rootfs` | tenant Pods: every container and initContainer sets `readOnlyRootFilesystem: true` | Deny |
| `require-explicit-security-context` | tenant Pods: the pod sets `runAsNonRoot: true` and a `RuntimeDefault` or `Localhost` seccomp profile; every container sets `allowPrivilegeEscalation: false` and drops `ALL`, and none sets `privileged`, `runAsNonRoot: false`, `runAsUser: 0` or `Unconfined` | Deny |
| `disallow-secrets-in-env` | all Pods: no `secretKeyRef` in `env`, no `secretRef` in `envFrom` | Audit |
| `require-ingress-tls` | all Ingresses: every rule has a host listed under `spec.tls`; tenant Ingresses take no wildcard host | Deny |
| `restrict-rbac-escalation` | Roles and ClusterRoles outside system namespaces: no `escalate`, `bind` or `impersonate`, no `nodes/proxy`; Roles in tenants also no `list` or `watch` on `secrets` | Deny |
| `restrict-secret-list-rbac` | Roles and ClusterRoles outside tenants and system namespaces that `list` or `watch` `secrets` (cert-manager, CNPG, Traefik and other operators do) | Audit |
| `deny-legacy-sa-token-secrets` | all Secrets of type `kubernetes.io/service-account-token` | Deny, background off |
| `block-ephemeral-containers` | Pods and `pods/ephemeralcontainers` in tenants labelled `baukit.dev/environment=production` | Deny, background off |
| `require-workload-netpol` | tenant Pods: a NetworkPolicy other than `default-deny` and `allow-dns-egress` with ingress or egress rules selects the Pod | Audit |
| `restrict-privileged-ports` | tenant Pods: no `containerPort` below 1024 | Deny |

`ValidatingPolicy` has one `validationActions` list per policy, so "Audit everywhere, Deny in
tenants" is two policies with complementary namespace selectors.

## Objects in deletion

A controller removes its finalizer from an object with an UPDATE, and the API server sends that UPDATE
to the policies like any other. An object that broke a policy before the policy existed, such as a Job
without `ttlSecondsAfterFinished`, would then stay in `Terminating`. Every policy that checks updates
therefore has the match condition `not-an-unchanged-object-in-deletion`. It skips an UPDATE when the old
object has a `deletionTimestamp` and only `status` or the rest of `metadata` changed. A change to
`spec`, `rules`, `data`, any other top-level field, a label or an annotation is still checked.

- The condition reads `request.object` and `request.oldObject`, not `object` and `oldObject`. Kyverno
  rewrites `object.spec` when it derives the rules for Deployments and Jobs from a Pod rule, which would
  compare the wrong fields. Kyverno also copies a condition that the API server can compile into one
  webhook per policy, and the API server cannot compile this one.
- `prevent-bare-pods` judges no UPDATE. `protect-tenant-metrics-proxy` has no condition, because it also
  protects the deletion of the proxy.
- A new policy needs the same condition. `../lint/ci-policies/test_deletion_condition.py` fails without
  it, and runs an unchanged and an edited object in deletion through three of the policies.

## Background scanning

Kyverno's reports controller scans existing objects for every policy with background scanning on and
writes the result to PolicyReports. It needs `get`, `list` and `watch` on each kind the policy
matches. Without them the policy still works at admission, but shows `READY=False` with
`RBACPermissionsGranted=False`. `../kyverno/background-scan-rbac.yaml` grants the kinds the built-in
`view` role leaves out. A policy that matches a new kind needs it there too, and
`../lint/test_kyverno_background_scan.py` fails until it is.

The reports controller may not read Secrets, so `deny-legacy-sa-token-secrets` runs at admission only.
It denies every new or updated token Secret and does not report the ones that already exist. List them
with:

```bash
kubectl get secrets --all-namespaces --field-selector type=kubernetes.io/service-account-token
```

`block-ephemeral-containers` runs at admission only as well. It matches the subresource
`pods/ephemeralcontainers`, which Kubernetes can neither list nor watch. The API server accepts
ephemeral containers only through that subresource, so admission sees each one that is added. A Pod
keeps the ones it got before its namespace became a production tenant, until it is replaced. List
every Pod that has one with:

```bash
kubectl get pods --all-namespaces -o jsonpath='{range .items[?(@.spec.ephemeralContainers)]}{.metadata.namespace}/{.metadata.name}{"\n"}{end}'
```

## Reliability policies

One replica is always allowed. A Deployment or StatefulSet counts as replicated when it sets
`replicas` above one or an HPA in its namespace targets it with `maxReplicas` above one. Only
replicated workloads need a PDB, a hostname spread or, for a StatefulSet, anti-affinity. The spread
accepts `ScheduleAnyway`, since the local platform has one node, and does not ask for a zone spread
while the cluster has one zone.

Several rules read a second object with `resource.List`: the HPA that makes a workload replicated,
the PDB, the Service in front of a pod, and the workloads a PDB selects. Flux may apply the workload
before that object. `require-pdb-for-replicated` would then deny a correct release, so it stays in
Audit with background scanning off; the offline bundle check enforces it. The Deny rules only grow
stricter once the second object exists: a workload applied before its HPA or Service is admitted
and checked again on its next update.

The API server sets `spec.replicas` to 1 before admission, so `validate-hpa` cannot tell an omitted
field from an explicit one by value. A create through an Update manager (Helm, `kubectl create`)
owns the defaulted value too. In the cluster a server-side apply that owns `f:spec.f:replicas` is a
violation, and so is an update of the main resource that changes `spec.replicas`; only the `scale`
subresource may. Flagger is exempt from the second check: it patches `spec.replicas` of a canary's
target to zero and back on the main resource (`pkg/canary/deployment_controller.go`). A rendered
manifest has no field owners, so offline the field must be absent.

### Single-instance Deployments

A Deployment whose process must not run beside itself declares it:

```yaml
metadata:
  annotations:
    baukit.dev/single-instance: "true"
spec:
  replicas: 1
  strategy:
    type: Recreate
```

`validate-rollout` then requires `Recreate` and at most one replica instead of RollingUpdate. It
reads the annotation of the Deployment, not of its pod template, and denies any value but `"true"`.
`validate-hpa` denies an HPA and `restrict-tenant-canaries` a Canary that targets such a Deployment.
Both check the HPA or Canary, not the Deployment, so one release can add the annotation and drop the
HPA. An HPA that stays shows up in the background scan. In the other direction, Flux dry-runs the
new HPA against the old Deployment, so remove the annotation one release earlier.

The tenant pays with its own downtime on every release, so no platform approval is needed. No
budget or spread rule applies to one replica. `BaukitServiceScrapeDown` fires after two minutes
without a successful scrape, so a process that takes longer to stop or start can trigger it.

On a rollout, `Recreate` waits until the old pods are gone. RollingUpdate with `maxSurge: 0` does
not: the new pod starts once the old ReplicaSet is scaled down, while the old pod still
terminates. `Recreate` is
[no guarantee outside a rollout](https://kubernetes.io/docs/concepts/workloads/controllers/deployment/#recreate-deployment).
A deleted or evicted pod is replaced while it still terminates, a pod on an unreachable node may
keep running, and `kubectl scale` uses the `scale` subresource, which no admission policy here
matches. A process whose correctness depends on running alone also needs a lease or a fenced write,
such as the job leases of `baukit-jobs` (`docs/guide/jobs.md`, "Leases and side effects").

`require-priorityclass` also accepts the classes listed in the optional ConfigMap
`kyverno/baukit-priority-classes`, key `classes`, one name per line. The cluster overlay owns it.
Without it only the platform classes pass.

`require-priorityclass-production` lets only the platform's `tenant-metrics-proxy` run at
`platform-standard` in a tenant. A tenant cannot create objects with that name or label
(`protect-tenant-metrics-proxy`).

`require-psa-labels` allows `privileged` only for `kube-system`, `observability-agents`, `kured` and
`falco`, and requires `restricted` on tenant namespaces.

`generate-tenant-defaults` gives every tenant namespace a `default-deny` NetworkPolicy, an
`allow-dns-egress` NetworkPolicy to CoreDNS and a `default-limits` LimitRange. It also runs for
namespaces that existed before the policy.

The LimitRange caps each container at 2Gi of memory and gives a container without memory settings
a 256Mi request and limit. It sets no CPU default and no CPU max, because LimitRanger turns either into a
CPU limit, which `require-memory-limit-equals-request` reports. A tenant that needs bigger
containers, such as one running Android emulators, gets an annotation on its Namespace:

```yaml
metadata:
  annotations:
    baukit.dev/container-max-memory: 6Gi
```

The platform operator sets it in the platform repo, next to the tenant component. Kyverno
re-renders `default-limits` when the Namespace changes, because the policy matches Namespace updates
and keeps its output synchronized. `restrict-tenant-container-max` rejects a value that is not a
Kubernetes quantity, a value above 8Gi, and a value below the LimitRange default limit 256Mi, which
the API server would refuse anyway. Tenants cannot raise their own limits.
Their `flux-reconciler` service account holds `admin` through a RoleBinding, which grants nothing on
cluster-scoped Namespaces, and the policy also denies a change of the annotation by a service
account of that namespace.

## Pod Security Standards

`pod-security-release.yaml` installs the upstream `kyverno-policies` chart `3.10.0` with the
`restricted` standard at `v1.37` in Audit mode cluster-wide, so PolicyReports show restricted gaps in
every namespace. The chart renders each policy once with a fixed name and one action, and its values
offer no namespace selector, so it cannot also Deny in tenants. Tenants get enforcement from Pod
Security Admission instead: the tenant component sets `pod-security.kubernetes.io/enforce:
restricted`, and `require-psa-labels` rejects a tenant namespace without it.

## Exceptions

`exceptions/` holds `PolicyException` objects (`policies.kyverno.io`). They must live in the
`kyverno` namespace and carry a `baukit.dev/reason` annotation naming the invariant. Each one names
the policies it lifts in `policyRefs` and matches one workload in `matchConditions`: its namespace and
controller name, the ReplicaSet `<deployment>-<pod-template-hash>` or the DaemonSet that owns the Pod,
or a ClusterRole by name. `../lint/budget.toml` holds their count, which may only go down. The
count covers the exceptions declared in files under `deploy/platform/` outside `overlays/` and
`lint/`. A consumer's own exceptions in its overlays do not count against it.

| Exception | Workload | Why |
|---|---|---|
| `k3s-coredns`, `k3s-local-path-provisioner`, `k3s-metrics-server` | k3s add-ons in `kube-system` | k3s deploys them from its embedded manifests; the platform renders no values for them |
| `k3s-servicelb-traefik` | ServiceLB pods for the `traefik` Service | they bind host ports and need `NET_ADMIN` and `ip_forward` |
| `falco` | Falco DaemonSet | the eBPF probe needs `BPF`, `PERFMON`, `SYS_RESOURCE`, `SYS_PTRACE`, host paths and AppArmor unconfined |
| `kured` | kured DaemonSet | it reboots the node through `nsenter` in the host PID namespace |
| `alloy` | Alloy DaemonSet | it reads root-owned logs under `/var/log/pods` |
| `node-exporter` | node-exporter DaemonSet | host metrics need the host network, PID namespace and filesystems |
| `cnpg-tenant-jobs` | The major-upgrade Job of a CNPG Cluster in a tenant namespace, `validate-jobs` only | CloudNativePG 1.31.0 sets no `ttlSecondsAfterFinished` on it, has no Cluster field for one and deletes the Job itself; only a Job with `cnpg.io/jobRole: major-upgrade` that the operator creates, owned by the Cluster named in `cnpg.io/cluster`, qualifies |
| `cnpg-tenant-roles` | Per-Cluster Roles from the CNPG operator and plugin-barman-cloud, `restrict-rbac-escalation` only | CloudNativePG 1.31.0 (`pkg/specs/roles.go`) lets each instance manager `get` and `watch` its Cluster's Secrets to reload certificates and passwords; plugin-barman-cloud 0.16.0 (`specs/role.go`) grants `get`, `watch` and `list` on the ObjectStore credentials. Both name the Secrets in `resourceNames`; the Role must be owned by the Cluster and created by that operator's service account |
| `cnpg-barman-plugin-volume` | CNPG instance pods, `require-emptydir-sizelimit` only | plugin-barman-cloud 0.16.0 adds the socket emptyDir `plugins` without a `sizeLimit` and offers no setting; every other emptyDir must still be bounded, the Cluster's through `ephemeralVolumesSizeLimit` |
| `prometheus-operator-rbac`, `delivery-controller-rbac` (Flagger and the `flux install` ClusterRoles), `kyverno-migrate-rbac` | chart and `flux install` ClusterRoles | upstream RBAC with `*` verbs or resources; the first two also list Secrets that monitors and Canaries reference, see each reason |
| `operator-secret-rbac` (cert-manager, CNPG and barman-cloud, Traefik), `tailscale-secret-rbac` | operator ClusterRoles and the Tailscale operator's Role, `restrict-secret-list-rbac` only | each operator reconciles Secrets that user objects name at runtime (certificates and ACME keys, Cluster credentials and ObjectStore keys, route TLS, proxy state), so `resourceNames` cannot list them |
| `posthog-env-secrets` | PostHog web, events, plugins, migrate and ClickHouse, `disallow-secrets-in-env` only | `posthog/posthog` release-1.43.1 and `clickhouse-server` 22.8 read their credentials from env alone |
| `falcosidekick-env-config` | falcosidekick Deployment, `disallow-secrets-in-env` only | chart 0.14.1 loads its output config Secret through `envFrom` with no file option; it holds no credential |

CNPG instance pods need no exception from `disallow-sa-token-automount`: since 1.31 the operator sets
`automountServiceAccountToken: false` and mounts a projected token volume. `disallow-secrets-in-env`
(Audit) reports the first instance pod of a Cluster with `bootstrap.initdb`, because its
`bootstrap-instance` init container reads the owner's username from the Secret through env. The entry
goes away when the operator next replaces the pod.

`tests/policy-exceptions` proves that an exception lifts only its own workload;
`tests/cnpg-operator-exceptions` and `tests/cnpg-operator-exceptions-tenant` do the same for the
CNPG exceptions, as the operator and as a tenant.

## Tests

Each policy has `tests/<name>/kyverno-test.yaml` with at least one passing and one failing resource.
Run the suites and the offline apply before anything deploys:

```bash
make policies        # or: mise run policies, sh scripts/kyverno-policies.sh all
make policies-test   # the kyverno test suites only
```

`scripts/kyverno-policies.sh` takes the kyverno and helm pins from `deploy/tools.toml`; install them
with `scripts/install-deploy-tools.sh --only flux,helm,kubeconform,kustomize,kyverno` (the apply
mode renders the platform with `validate.sh --render-to`). `test` runs `kyverno test` on this
directory and on `../lint/ci-policies/tests/`. `apply` renders `baukit-app` with every values
profile and applies the cluster policy set and the Pod Security chart policies; see
`../lint/ci-policies/README.md`. The gate step `kyverno-policies` and the CI job of the same name
run `all`, and `validate.sh` calls the script for its policy part over every platform render.

Expected `skip` results do not bite: the CLI reports an excluded resource as matching any
expectation. The script therefore counts the expected rows and fails a suite that has no `fail`
row, and a validating policy that has none in its suite.

## Cross-resource rules offline

`require-workload-netpol` lists the NetworkPolicies in the Pod's namespace with `resource.List`. In
the cluster it stays Audit, because Flux may apply a Deployment before its NetworkPolicy. Offline,
`run_cluster_policies.py` puts every rendered NetworkPolicy in the context file, and a stand-in
without a namespace when the render has none, so the list does not error.

`kyverno apply` (CLI 1.20.0) does not let CEL `resource.List` see objects passed with
`--resource`. A `ValidatingPolicy` that lists PodDisruptionBudgets errors with
`poddisruptionbudgets.policy resource not found` on every Deployment in the run. Passing the same
render again in a `--context-file` (a `cli.kyverno.io/v1alpha1` `Context`) makes the list work: the
Deployment with a matching PDB passes and the one without fails. A rule that pairs two objects
from one render, such as a PDB for a replicated workload, therefore needs the render in the
context file, as `run_cluster_policies.py` already does for Ingresses. It also adds every rendered
Deployment, StatefulSet, HPA, PDB and Service with its namespace, and an empty stand-in for each of
those kinds that no render has, so the reliability policies can list them;
`test_sibling_context.py` covers it.
`../lint/ci-policies/test_resource_list_siblings.py` pins both answers with the policy and
resources in `../lint/ci-policies/resource-list-siblings/`, so a CLI upgrade that changes either
fails `platform-validate`.

The bundle checks in `../lint/ci-policies/bundle/` build on that. They enforce the cross-resource
rules over one whole render, where Flux apply order cannot get in the way: a PodDisruptionBudget for
every replicated Deployment or StatefulSet (`replicas > 1`, or an HPA with `maxReplicas > 1`),
a NetworkPolicy with an ingress or egress rule for every workload besides the default deny, and
Service and HPA selectors that match a workload. `make policies` runs them over every `baukit-app`
profile, and `baukit policy check` runs them over a product's values and overlays. The
`../lint/ci-policies/README.md` section on bundle checks describes the context they need.

`verify-baukit-images` checks signatures against the public key in the ConfigMap
`kyverno/baukit-image-signing-key` (key `cosign.pub`), which the cluster overlay owns like the
registry allowlist. Signatures are key-based cosign bundles without a Rekor entry. Kyverno pulls them
with the dockerconfigjson Secret `kyverno/baukit-image-verify-registry` (a `read:packages` token). The
policy names only that Secret, and the Kyverno controllers can already read Secrets in their own
namespace, so no RBAC changes. Without the Secret Kyverno pulls anonymously, private GHCR refuses,
and every product Pod is denied.

The policy also requires an in-toto attestation with predicate type
`https://slsa.dev/provenance/v1` on each product image, signed with the same key. The release
script writes it with `cosign attest --type slsaprovenance1`. An image with a signature and no
provenance is denied.

The offline suite covers the tag-only product image and initContainer (denied: verification needs a
digest) and a third-party image (skipped). Signature checks need the registry, so
`run_cluster_policies.py` leaves this policy out of the static render and pins the app profiles'
placeholder tags by a dummy digest.
