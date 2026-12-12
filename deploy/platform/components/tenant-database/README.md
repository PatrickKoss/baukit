# Tenant database component

Gives one product a database on the shared `postgres-cluster`, an owner role whose password CNPG generates and
rotates, and a copy of that password in the product's namespace. Use it once per database, from the platform
repository, in a kustomization of its own without `namespace:`, because its objects live in two namespaces:

```yaml
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
resources:
  - tenant-database.yaml  # ConfigMap baukit-tenant-database, see below
components:
  - ../../baukit/deploy/platform/components/tenant-database
```

A ConfigMap that is not applied carries the parameters. The build fails without it.

```yaml
apiVersion: v1
kind: ConfigMap
metadata:
  name: baukit-tenant-database
  annotations:
    config.kubernetes.io/local-config: "true"
data:
  namespace: shop-prod  # the tenant namespace
  name: shop            # prefix of the Kubernetes objects, with dashes
  database: shop        # PostgreSQL database and prefix of its owner, with underscores
```

| Object | Namespace | What it is |
|---|---|---|
| `DatabaseRole` `shop-database` | `postgres` | role `shop` without login, which `pg_hba` needs |
| `DatabaseRole` `shop-owner` | `postgres` | role `shop_owner`, at most 25 connections, generated password |
| `Database` `shop` | `postgres` | the database |
| Role and RoleBinding `shop-owner-password` | `postgres` | Kyverno may `get` the one generated Secret |
| Secret `platform-db-shop-owner` | tenant | the copy, with the keys `username` and `password` |
| Role and RoleBinding `platform-db-shop-owner` | tenant | Kyverno may `get` and `update` the one copy |
| ConfigMap `platform-db-shop-owner` | `postgres` | Kyverno changes it every 10 minutes to repeat a missed copy |

The tenant namespace needs the labels of [`components/tenant`](../tenant/README.md) and
`baukit.dev/postgres-client: "true"`. Two tenants cannot share a `name`, because the objects in `postgres` would
collide in the build or in Flux.

## Owner timeouts

PgBouncer drops the client's startup options, and `DatabaseRole` has no field for role settings. The owner sets
the default timeouts of `baukit-config` on itself once, over a direct connection with the login from the copy.
The settings belong to the role, so a rotation keeps them.

```sh
psql "host=postgres-cluster-rw.postgres dbname=shop user=shop_owner sslmode=require" \
  -c "ALTER ROLE shop_owner SET statement_timeout = '29s'" \
  -c "ALTER ROLE shop_owner SET lock_timeout = '5s'" \
  -c "ALTER ROLE shop_owner SET idle_in_transaction_session_timeout = '60s'"
```

## Use it in the app

Set `backing.postgres.passwordSecretRef.name: platform-db-shop-owner` in the app chart and take the login out of
the database URLs. "Rotated database passwords" in the chart's README shows the values.

## How the copy works

1. Flux creates `platform-db-shop-owner` empty. The annotation `kustomize.toolkit.fluxcd.io/ssa: IfNotPresent`
   keeps Flux from applying it again, so Flux does not revert the copy.
2. CNPG writes a password into `shop-owner-password`, runs `ALTER ROLE` and then sets
   `status.secretResourceVersion` on the `DatabaseRole`.
3. That status change triggers the policy `copy-database-credentials`. It copies only when the status names the
   current version of the source Secret, so the copy never has a password that PostgreSQL does not accept yet.

An empty `platform-db-*` Secret is a trigger too. A copy that someone deleted is filled when Flux creates it
again, not at the next rotation. The annotation `baukit.dev/credentials-namespace` on the owner names the
target namespace, and only someone who may edit a `DatabaseRole` in `postgres` can change it. The policy
`protect-platform-database-credentials` keeps the tenant from creating, editing or deleting a Secret, Role or
RoleBinding whose name starts with `platform-db-`.

Every 10 minutes and at each start of its background controller, Kyverno runs the policy
`resync-database-credentials`. It changes a value in the ConfigMap `platform-db-shop-owner` in `postgres`, and
that update triggers the copy as well. A copy that already has the current password does not change.

### Longest waits for the copy

| Case | The copy is filled |
|---|---|
| Rotation | within a second of the new status |
| New product | within a second of the first status. CNPG tries a role again after 30 seconds if its cluster or parent role was not ready |
| Placeholder or namespace deleted and created again | within a second of the new placeholder, which Flux creates at its next reconciliation |
| Kyverno installed later, or its background controller down during the rotation | seconds after the background controller starts |
| Admission controller crashed or drained during the rotation | when CNPG repeats its status update. Its retries back off to at most 17 minutes |
| Admission controller scaled to zero during the rotation, or a copy that failed more often than Kyverno retries | at the next resync, at most 10 minutes after Kyverno is back |

To repeat the copy at once, change the ConfigMap:

```sh
kubectl -n postgres annotate configmap platform-db-shop-owner resync="$(date +%s)" --overwrite
```

### What the app sees

After the copy, the kubelet needs up to 90 seconds to refresh the mounted file, and the process up to 15 seconds
to read it. PostgreSQL has one password per role, so it refuses new logins with the old one in that time. Open
connections keep working, also the ones that PgBouncer holds. A pool that has to grow, a pod that starts and a
connection that PostgreSQL closed all wait for the new file. Rotate outside peak hours.

A pod that started before its placeholder was filled mounts the volume at the kubelet's next try, at most about
two minutes later.

## Rotate now

```sh
kubectl -n postgres annotate databaserole shop-owner cnpg.io/rotatePassword=now --overwrite
```

## Offboarding

Remove the kustomization from the platform repository. Flux deletes the copy, the Roles and RoleBindings and the
CNPG objects. With the `DatabaseRole`, CNPG deletes the generated Secret.

`databaseRoleReclaimPolicy: retain` and `databaseReclaimPolicy: retain` keep the role and the data in PostgreSQL.
The role keeps its last password and can log in until the `VALID UNTIL` date that CNPG set, at most 30 days
later. Close it at once from a superuser session, and drop both when the data may go:

```sql
ALTER ROLE shop_owner NOLOGIN PASSWORD NULL;
```

If you delete only the `DatabaseRole`, the copy stays with the last password, since Kyverno never deletes it.
Delete `platform-db-shop-owner` yourself as a cluster admin or remove the whole component.
