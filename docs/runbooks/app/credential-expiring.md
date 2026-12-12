# BaukitCredentialExpiring

## Meaning

A certificate or token that the service has loaded has less than 5% of its lifetime left, and the
service did not load a new one. For a certificate of 90 days that is four and a half days, for a token of
one hour three minutes. Renewal normally happens well before that.

## Impact

When the credential expires, the other side refuses new connections or requests that use it. For a
short-lived token this can have happened already.

## First checks

The alert's own signal first, as the share of the lifetime that is left:

```promql triage id=lifetime-left expect="< 0.05"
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

- The Secret still holds the old certificate: fix the issuer. Look at the events of the cert-manager
  `Certificate` or the CloudNativePG `Cluster` that owns it.
- The Secret holds a new one and the service rejects it: follow
  [BaukitSecretReloadRejected](secret-reload-rejected.md).
- The Secret holds a new one and the age above keeps growing without a rejection: the reload loop is
  stuck. Restart the pods.
- One pod only: compare the file in that pod with the Secret, then delete the pod.

## Escalation

Product team. Page the platform team when the issuer does not renew.
