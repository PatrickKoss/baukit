# BaukitIdentityProviderUnavailable

## Meaning

For ten minutes, the probe of at least one API pod has failed: `readiness_check_status` is `0` for
`check="identity_provider_probe"`. Every 15 seconds the API calls the identity provider with the
credential that deletes accounts. Two causes look the same in the metric:

- The provider refuses the credential. Someone rotated or deleted it, or it expired.
- The provider does not answer, or the pod cannot reach it.

## Impact

Account deletions wait and are tried again. The generated product makes 100 attempts, about 3.8 hours on
average. Deletions that are older fail and need a rerun.

API pods that are ready stay ready. A pod that starts now does not become ready, so do not deploy or
restart the API before the fix.

If the provider is down, users cannot sign in either. If only the credential is refused, sign-in works
unless the browser session uses the same client.

## First checks

The alert's own signal, for each pod. One pod means an old secret file or a network problem of one node:

```promql triage id=probe-failing expect="== 0"
min by (instance) (readiness_check_status{service="<service>", environment="<environment>", check="identity_provider_probe"})
```

Whether the provider refuses the client. A line of this log means yes. Clerk and
WorkOS use an API key here, and a refused one shows only as status 401 in the second query:

```logql
{service="<service>", environment="<environment>"} | json | message="OAuth client authentication failed"
```

Whether calls to the provider fail, and how:

```promql
sum by (destination, status, outcome) (rate(egress_requests_total{service="<service>", environment="<environment>"}[10m]))
```

Whether the pods loaded the last change of the Secret:

```promql
sum by (instance, outcome) (increase(secret_reloads_total{service="<service>", environment="<environment>"}[6h]))
```

## Fix

The provider refuses the credential:

1. If one of the pods rejects its secret files, follow
   [BaukitSecretReloadRejected](secret-reload-rejected.md).
2. Create a new secret or key at the provider and write it into the runtime Secret under the same key.
   [The guide](../../guide/auth.md#authenticate-to-the-provider-and-rotate-the-credential) names the
   settings of each provider. The API and the worker read the file again without a restart.
3. A client that signs in with a ServiceAccount token has no secret. Compare the audience of
   `serviceAccount.projectedToken` and the subject `system:serviceaccount:<namespace>:<name>` with the
   client at the provider.

The provider does not answer:

1. Look at the status page of the provider, or at the pods and alerts of your own Keycloak.
2. If others reach it, check DNS and the egress NetworkPolicy of the release.
3. If calls end with an open circuit, follow [BaukitEgressCircuitOpen](egress-circuit-open.md).

The gauge returns to `1` with the next probe and the next `/readyz` run. Then look for deletions that ran
out of attempts and rerun them, as
[the erasure README](../../../rust/crates/baukit-erasure/README.md#identity-deletion-worker) describes.

## Escalation

Product team. The platform team when Keycloak runs on the platform cluster. Support of the provider when
its status page shows nothing.
