# BaukitEgressDestinationUndeclared

## Meaning

A pod called a destination through `baukit-egress` in the last 7 days, and the data inventory of its
app has no `[egress.<destination>]` entry. `destination` is the name the client was built with, not a
host. The declared list is the file at `destinations_rule` in `platform-map.toml` of the GitOps
repository, which `baukit platform architecture --write` writes. Without that file the alert never fires.

## Impact

Either the inventory is incomplete, and so are the privacy documents made from it, or a pod sends data
to someone nobody approved.

## First checks

The alert's own signal first:

```promql triage id=undeclared-destinations
max by (namespace, container, destination) (
  last_over_time(baukit:egress_edge_last_seen:timestamp_seconds[15m])
) > time() - 7 * 86400
unless on (namespace, destination)
last_over_time(baukit:egress_destination_declared:info[15m])
```

The configured host. `user-chosen` means that no operator listed one:

```promql
group by (server_address) (last_over_time(egress_destination_info{namespace="<namespace>", destination="<destination>"}[1d]))
```

The client in the source of the app, and the commit that added it:

```sh
git log -S '"<destination>"' --oneline -- backend
```

## Fix

- The call is wanted: add `[egress.<destination>]` to `data-inventory.toml` of the app and push it. Then
  run `git fetch` in the checkout of the app and `baukit platform architecture --write --update` in the
  GitOps repository, and commit the files.
- The entry exists: the list is older than the entry. Write it again as above.
  `baukit platform architecture --check` doesn't see this while `platform-map.lock` has the older commit.
- Nobody knows the call: treat the pod as compromised. Remove the host from the app's egress policy, keep
  the pod's logs and traces, and find the commit or image that brought the client in.

The alert ends when the list has the entry, or 7 days after the last call.

## Escalation

Product team of the namespace. For a destination that nobody can explain, the person responsible for
security.
