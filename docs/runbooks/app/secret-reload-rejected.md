# BaukitSecretReloadRejected

## Meaning

At least one pod of the service has rejected its secret files for 15 minutes: `secret_reload_rejected`
is `1`. A file is missing, empty or unreadable, or the configuration does not validate with the new
values. The pod keeps the last good values and stays ready.

## Impact

Nothing fails yet. It fails when the other side stops accepting the old values. A pod that starts now
reads the broken files and does not start, so do not restart or deploy the service before the fix.

## First checks

The alert's own signal first:

```promql triage id=rejecting-pods expect="> 0"
max by (instance) (secret_reload_rejected{service="<service>", environment="<environment>"})
```

The reason and the file name are in the logs:

```logql
{service="<service>", environment="<environment>"} | json | message=~"secret reload rejected.*"
```

Whether the Secret has the key and a value, without printing the value:

```sh
kubectl -n <namespace> get secret <secret> -o json | jq '.data | map_values(length)'
```

## Fix

- The file is missing: restore the key in the Secret under its old name.
- The file is empty: write the value again at its source, such as the secret store or the operator that
  creates the Secret.
- The configuration does not validate: the log names the fields. Correct the value at its source.
- All pods of one node report a read error: check the kubelet and the disk of that node.

Kubelet updates the mounted files within a few minutes and the next poll loads them. The log line
`secret reload recovered` and a `0` in the query above show that it worked. No restart is needed.

## Escalation

Product team. Include the owner of the rotation when the source wrote the broken value.
