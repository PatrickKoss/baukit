# BaukitCredentialExpiring

## Meaning

The service did not load a new version of a certificate or token that is about to expire. The alert fires when
less than 25% of a lifetime of a day or more is left, and when less than 5% of a shorter one is left. For a
certificate of 168 hours that is 42 hours, for a token of one hour three minutes.

A client certificate that the service reports must be renewed with at least a third of its lifetime left. One
that is renewed later fires in every cycle although nothing is broken. CloudNativePG's default for a
`DatabaseRole` is such a case: 90 days, renewed 7 days before the end. Set `duration` and `renewBefore` there.

## Impact

When the credential expires, the other side refuses new connections or requests that use it. For a
short-lived token this can have happened already.

## First checks

The alert's own signal first, as the share of the lifetime that is left:

```promql triage id=lifetime-left expect="< 0.25"
min by (instance, credential) (
  (credential_expiry_timestamp_seconds{service="<service>", environment="<environment>"} - time())
  /
  (credential_expiry_timestamp_seconds{service="<service>", environment="<environment>"}
    - credential_issued_timestamp_seconds{service="<service>", environment="<environment>"})
)
```

Whether the service rejects the new file or its reload loop is stuck. Both show a growing age:

```promql
time() - min by (instance) (secret_reload_last_success_timestamp_seconds{service="<service>", environment="<environment>"})
```

Whether the source renewed the certificate:

```sh
kubectl -n <namespace> get secret <secret> -o jsonpath='{.data.tls\.crt}' | base64 -d | openssl x509 -noout -dates
```

## Fix

- The issuer is not due yet: the certificate is renewed with less than a third of its lifetime left. Raise
  `renewBefore`.
- The Secret still holds the old certificate: fix the issuer. Look at the events of the cert-manager
  `Certificate` or the CloudNativePG `Cluster` that owns it.
- The Secret holds a new one and the service rejects it: follow
  [BaukitSecretReloadRejected](secret-reload-rejected.md).
- The Secret holds a new one and the age above keeps growing without a rejection: the reload loop is
  stuck. Restart the pods.
- One pod only: compare the file in that pod with the Secret, then delete the pod.

## Escalation

Product team. Page the platform team when the issuer does not renew.
