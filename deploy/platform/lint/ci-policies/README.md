# Flux convention policies

Kyverno `ValidatingPolicy` objects for Flux HelmRelease, HelmRepository, OCIRepository and
Kustomization objects, and for CNPG `Pooler` and `Cluster` objects, whose pods only the operator
renders. They run only offline, from `validate.sh`, and never load into a cluster.
Cluster policies live in `../../kyverno-policies/`.

| Policy | Rule |
|---|---|
| `helmrelease-exact-chart-version` | a HelmRepository chart pins one exact version |
| `helmrelease-remediation-retries` | `install.remediation.retries` and `upgrade.remediation.retries` are set |
| `helmrelease-cleanup-on-fail` | `upgrade.cleanupOnFail: true` |
| `helmrelease-timeout` | `spec.timeout` is set |
| `helmrelease-drift-detection` | `driftDetection.mode` is `enabled` |
| `helmrelease-crd-policy` | charts with a Helm `crds/` directory use `CreateReplace` on install and upgrade |
| `helmrelease-helm-tests` | charts that render Helm test hooks set `test.enable: true` |
| `chart-source-interval` | HelmRepository and OCIRepository `spec.interval` is 1h or more |
| `ocirepository-exact-ref` | `spec.ref` is a digest or an exact version tag |
| `kustomization-prune` | `prune: true` |
| `kustomization-wait` | `wait: true` |
| `kustomization-dead-health-checks` | no `healthChecks` list next to `wait: true` |
| `helmrelease-env-secret-refs` | HelmRelease `env` and `extraEnv` values, top level or one section down, use no `secretKeyRef` |
| `cnpg-cluster-fast-shutdown` | a CNPG `Cluster` sets `smartShutdownTimeout: 0`, and an explicit `stopDelay` leaves 15 seconds for the fast shutdown |
| `pooler-memory-limit-equals-request` | a CNPG `Pooler` declares the `bootstrap-controller` init container, and every template container's memory limit equals its request |

There is no exception mechanism. Fix the base.

`chart-contents.toml` records, per pinned chart, whether it ships CRDs in a `crds/` directory
(in the chart or a subchart) and whether its render contains a `helm.sh/hook: test` object. The
`chartsWithCrds` and `chartsWithTests` lists in the two policies come from it. `run_ci_policies.py`
fails when the file or the lists drift from the pinned charts. After a chart bump, regenerate both:

```sh
deploy/platform/validate.sh --render-to /tmp/rendered
python3 deploy/platform/lint/ci-policies/chart_contents.py --rendered /tmp/rendered \
  --chart-cache deploy/platform/.helm-cache --write
```

Each policy has `tests/<name>/kyverno-test.yaml` with passing and failing resources:

```sh
kyverno test deploy/platform/lint/ci-policies/tests/
```

## In-cluster policies offline

`scripts/kyverno-policies.sh` drives two scripts here. `kyverno_suites.py` runs `kyverno test
--require-tests --detailed-results` over `../../kyverno-policies/tests/` and `tests/`, and fails a
suite whose expected rows hold no `fail`. `run_cluster_policies.py` runs `kyverno apply` once per
`baukit-app` profile and, with `--scope all`, once per rendered base, overlay and HelmRelease chart.
`validate.sh` calls the script with `--scope all` after the Flux conventions; `make policies`
renders the platform itself and checks only the profiles.

The profiles are the chart rendered with `deploy/chart/baukit-app/tests/images-values.yaml` (the
defaults plus the required image tags), `tests/all-options-values.yaml`,
`kyverno-policies/tests/app-profiles/generated-platform-values.yaml`, and every file in
`deploy/chart/baukit-app/ci/*.yaml`, helm's own profile directory, when it exists.
`--app-values NAME=FILE` adds one more. Each apply uses every Kyverno policy the rendered bases
install (the baukit set and the upstream Pod Security chart) plus `policies/` here.

The stage reads its cluster state from the render, not from a cluster:

- `PolicyException` objects come from the rendered bases, so the gate sees exactly what Flux
  applies from `kyverno-policies/exceptions/`.
- Namespace labels come from the rendered Namespaces. The `baukit-app` profiles land in a
  `product` namespace labelled like `components/tenant`, plus `baukit.dev/environment:
  production`. That Namespace is also applied with each profile, so tenant policies that select
  by namespace label evaluate.
- `resource.Get` and `resource.List` see the overlay's `kyverno/baukit-registry-allowlist`
  ConfigMap and every rendered Ingress.
- Chart objects without a namespace get the HelmRelease's target namespace.

A `fail` fails the gate when its policy rejects at admission (`Deny`) or runs only here (`CI`).
A `fail` from an `Audit` policy is listed in the report and does not fail the gate, because the
cluster would only report it. Every `error` fails the gate, and so does a run with no results.
The per-policy table, with each finding, lands in `.ci-gate/platform-kyverno-policies.txt` from
`validate.sh` and in `.ci-gate/kyverno-policies.txt` from `make policies`. The raw Kyverno policy
reports, one per applied universe, land next to them as `platform-kyverno-policy-report.json` and
`kyverno-policy-report.json`.

## Bundle checks

`bundle/` holds Deny policies that pair objects of one render (KL-3):

| Policy | Rule |
|---|---|
| `bundle-pdb-for-replicated` | a Deployment or StatefulSet with `replicas > 1`, or targeted by an HPA with `maxReplicas > 1`, is selected by a PodDisruptionBudget |
| `bundle-workload-netpol` | every Deployment, StatefulSet, DaemonSet, Job and CronJob is selected by a NetworkPolicy with an ingress or egress rule |
| `bundle-service-selector` | a Service with a selector selects a Deployment, StatefulSet or DaemonSet, or names a CNPG Cluster in the render |
| `bundle-hpa-target` | an HPA's `scaleTargetRef` names a Deployment or StatefulSet in the render |
| `bundle-backup` | a CNPG Cluster archives its WAL with a plugin and has a running ScheduledBackup, and a PersistentVolumeClaim, a StatefulSet with claim templates or a bucket names the CronJob that copies it, or the object says why it needs no backup |

They list siblings with CEL `resource.List`, which offline `kyverno apply` answers only from a
`--context-file`. `bundle_checks.py` builds that context per render: every object of a kind the
policies list, plus an empty stand-in in namespace `""` for each listed kind the render lacks,
because a list of a kind with no object errors. A list in the release namespace never returns a
stand-in, and `test_bundle_checks.py` pins that. Other kinds stay out of the context, since the
in-memory client fails on a custom kind without its CRD. `cnpg-crds.yaml` holds schemaless CRDs of the
CNPG kinds that `bundle-backup` reads. Selectors match on `matchLabels` and `matchExpressions`.

`run_cluster_policies.py` runs the bundle policies once per `baukit-app` profile, as universe
`bundle-app-<profile>`, next to the cluster policies. Their table mode is `Bundle`, and every fail
fails the gate. Platform bases and overlays run only `bundle-backup`, because their workloads follow
upstream projects and their data still needs a backup. Charts run none of them, so the volumes that the
Prometheus, Loki and Tempo charts create from their values stay unchecked. `baukit policy check` embeds the same `bundle/` files and runs them for
products. A new `bundle/` policy needs its listed kinds in `LISTED_KINDS` in `bundle_checks.py` and
in `KNOWN_KINDS` in `cli/src/policy/bundle.rs`; tests on both sides fail until they are there.

`generated-platform-values.yaml` is the `deploy/values.yaml` that `baukit new` writes for the
`platform` snapshot flavor. A test compares its sha256 with `cli/tests/snapshots/platform.tree`,
so a template change that re-blesses the snapshot also needs a fresh copy.
