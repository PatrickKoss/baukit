# BaukitDataKeyUnopenable

## Meaning

For 15 minutes, a ring has had data keys that neither the current nor the previous root key opens, or
rows that their own data key does not open.

## Impact

Reads of the affected data fail. When the active key is affected, writes fail as soon as a pod starts and
has no copy of the key in memory. The rotation makes no new key while a data key does not open.

## First checks

The alert's own signal first. The data keys, then the rows:

```promql triage id=unopenable-keys
max by (instance, ring) (data_key_unopenable_keys{service="<service>", environment="<environment>"})
```

```promql triage id=unopenable-rows
max by (ring) (data_key_unopenable_rows{service="<service>", environment="<environment>"})
```

Whether the pods run on old secret files:

```promql
max by (instance) (secret_reload_rejected{service="<service>", environment="<environment>"})
```

When the root key changed last, without printing a value:

```sh
kubectl -n <namespace> get secret <secret> -o json | jq '.metadata.managedFields | map({manager, time})'
```

## Fix

Do not restart or deploy the service before the data keys open again. Running pods keep the opened
keys in memory and can still serve their data.

- Data keys do not open on every pod: the root key was replaced and its old value is not in the
  previous root key. Take the old value from the secret store's history and put it into the setting of
  the previous root key. The next pass opens every data key with it and wraps them with the current one.
- Data keys do not open on one pod only: that pod has old secret files. Follow
  [BaukitSecretReloadRejected](secret-reload-rejected.md).
- The database was restored from a backup: the backup needs the root key of its time. Put that key into
  the setting of the previous root key.
- Data keys open and rows do not: the rows were changed outside the service or written under another
  scope or owner. Restore them from a backup, or delete them and let the user connect again.

Keep the old root key until `data_key_unopenable_keys` is zero on every pod and
`data_key_state_changes_total{change="rewrapped"}` rose by the number of data keys. Without that root key
and without a backup of it the data is lost.

## Escalation

Product team at once. Page the owner of the secret store when the old root key is missing there.
