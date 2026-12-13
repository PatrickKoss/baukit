# BaukitFluxSourceFetchFailing

## Meaning

A Flux GitRepository, OCIRepository or HelmRepository has reported `Ready=False` for 10 minutes.
source-controller cannot fetch or verify the artifact.

## Impact

Every Kustomization and HelmRelease that uses this source stays on the last fetched revision. New
commits, charts and security fixes do not deploy.

## First checks

The alert's own signal first:

```promql triage id=sources-not-ready expect="> 0"
max by (customresource_kind, exported_namespace, name) (gotk_resource_info{customresource_kind=~"GitRepository|OCIRepository|HelmRepository", ready="False"})
```

```bash
flux get sources all -A --status-selector ready=false
kubectl -n <namespace> describe <kind> <name>
kubectl -n flux-system logs deploy/source-controller --since=30m | grep '<name>'
```

```promql
gotk_resource_info{ready="False", customresource_kind=~"GitRepository|OCIRepository|HelmRepository"}
```

```logql
{namespace="flux-system", container="manager"} |= "<name>" |= "error"
```

## Fix

- Authentication failed: the deploy key or token in `spec.secretRef` expired or was rotated. Rotate the
  Secret and run `flux reconcile source git <name> -n <namespace>`.
- DNS or network: the source-controller log names the address and port it could not reach. The NetworkPolicy
  `allow-sources-egress` in `flux-system` opens 22 and 443 to public addresses only. A source on a private
  address or another port needs its own egress policy for `app: source-controller`, in the cluster's
  `flux-system/kustomization.yaml`. `kubectl -n flux-system get networkpolicy` lists what is applied.
- Signature or digest verification failed: someone pushed an unsigned artifact or the trusted key
  changed. Do not disable verification; fix the signing.
- The upstream is down (GitHub, a chart repo): wait, and confirm on its status page.

## Escalation

Page the platform owner if the source of the platform itself (`flux-system/flux-system`) fails for an
hour.
