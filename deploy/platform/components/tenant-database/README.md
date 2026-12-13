# Tenant database component

Gives one product a database on the shared `postgres-cluster`, two logins whose passwords CNPG generates and
rotates in turn, and a copy of the current login in the product's namespace. Use it once per database, from the platform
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
  database: shop        # PostgreSQL database and prefix of its logins, with underscores
```

| Object | Namespace | What it is |
|---|---|---|
| `DatabaseRole` `shop-database` | `postgres` | role `shop` without login. It owns the database, and `pg_hba` needs it |
| `DatabaseRole` `shop-owner-a`, `shop-owner-b` | `postgres` | logins `shop_owner_a` and `shop_owner_b`, members of `shop`, generated passwords |
| `Database` `shop` | `postgres` | the database, at most 30 connections of both logins together |
| Role and RoleBinding `shop-owner-password` | `postgres` | Kyverno may `get` the two generated Secrets |
| Secret `platform-db-shop-owner` | tenant | the copy, with the keys `username` and `password` of one login |
| Role and RoleBinding `platform-db-shop-owner` | tenant | Kyverno may `get` and `update` the one copy |
| ConfigMap `platform-db-shop-owner` | `postgres` | Kyverno changes it every hour to repeat a missed copy |

The tenant namespace needs the labels of [`components/tenant`](../tenant/README.md) and
`baukit.dev/postgres-client: "true"`. Two tenants cannot share a `name`, because the objects in `postgres` would
collide in the build or in Flux.

## Two logins

PostgreSQL keeps one password per role, so a rotation ends the old password at once, while a pod needs up to two
minutes to read the new one. With two logins nobody has to wait. The copy holds the login whose password expires
last. When CNPG rotates the other one, that one expires last, and the copy changes to it. The old login keeps
its password until its own rotation, so a pod with the old file goes on.

CNPG rotates `shop_owner_a` every 552 hours and `shop_owner_b` every 555 hours. They are created together, so
the first two rotations are three hours apart and every later pair three hours further. A missed copy is
repaired within an hour, long before the next rotation. After more than eleven years the two meet again, and one
rotation then has the gap of a single login. `lint/test_tenant_database.py` plays ten years through. Keep
the two `duration` values different if you patch them.

Objects that a migration creates must belong to `shop`, or the other login cannot alter them.
`baukit_ops::connect_for_migrations`, which every generated `migrate` binary uses, acts as the owner of the
database, so the migrations need no change. Another tool runs `SET ROLE shop` at the start of its session.
Migrations need a direct connection, see `backing.postgres.shared.directUrlSecretRef` of the app chart. Through
the pooler, each login owns what it creates.

The database refuses a connection beyond 30, whichever login asks. Each login has the same limit, so a product
that raises the limit of its own database, which its owner may do, gets at most 60.

## Database timeouts

PgBouncer drops the client's startup options, and neither `DatabaseRole` nor `Database` has a field for such
settings. Set the default timeouts of `baukit-config` on the database once, over a direct connection with the
login from the copy. They hold for both logins, and a rotation keeps them.

```sh
psql "host=postgres-cluster-rw.postgres dbname=shop user=shop_owner_b sslmode=require" \
  -c "ALTER DATABASE shop SET statement_timeout = '29s'" \
  -c "ALTER DATABASE shop SET lock_timeout = '5s'" \
  -c "ALTER DATABASE shop SET idle_in_transaction_session_timeout = '60s'"
```

## Use it in the app

Set `backing.postgres.passwordSecretRef.name: platform-db-shop-owner` in the app chart and take the login out of
the database URLs. "Rotated database passwords" in the chart's README shows the values.

The worker and the migrations can log in with a client certificate instead. See
[`components/tenant-database-certificate`](../tenant-database-certificate/README.md).

## How the copy works

1. Flux creates `platform-db-shop-owner` empty. The annotation `kustomize.toolkit.fluxcd.io/ssa: IfNotPresent`
   keeps Flux from applying it again, so Flux does not revert the copy.
2. CNPG writes a password into `shop-owner-a-password` or `shop-owner-b-password`. Its operator sets
   `status.password.expiration` on the `DatabaseRole`, and its instance manager runs `ALTER ROLE` and then sets
   `status.secretResourceVersion`. Either field can come first.
3. Each of the two changes triggers the policy `copy-database-credentials`. It picks the login whose
   `status.password.expiration` is later, and copies it only when the status names the current version of its
   Secret, so the copy never has a password that PostgreSQL does not accept yet. Until then the copy keeps the
   login it has. Only an empty copy takes the other login meanwhile.

The policy reads both roles each time, so the order of their status changes does not matter, and a copy never
goes back to the older login.

An empty `platform-db-*` Secret is a trigger too. A copy that someone deleted is filled when Flux creates it
again, not at the next rotation. The annotation `baukit.dev/credentials-namespace` on both logins names the
target namespace, and Kyverno copies nothing if they differ. Only someone who may edit a `DatabaseRole` in
`postgres` can change it. The policy `protect-platform-database-credentials` keeps the tenant from creating, editing or deleting a Secret, Role or
RoleBinding whose name starts with `platform-db-`.

Every hour and at each start of its background controller, Kyverno runs the policy
`resync-database-credentials`. It changes a value in the ConfigMap `platform-db-shop-owner` in `postgres`, and
that update triggers the copy as well. A copy that already has the current login does not change.

### Longest waits for the copy

| Case | The copy is filled |
|---|---|
| Rotation | within a second of the new status |
| New product | within a second of the first status. CNPG tries a role again after 30 seconds if its cluster or parent role was not ready |
| Placeholder or namespace deleted and created again | within a second of the new placeholder, which Flux creates at its next reconciliation |
| Kyverno installed later, or its background controller down during the rotation | seconds after the background controller starts |
| Admission controller crashed or drained during the rotation | when CNPG repeats its status update. Its retries back off to at most 17 minutes |
| Admission controller scaled to zero during the rotation, or a copy that failed more often than Kyverno retries | at the next resync, at most an hour after Kyverno is back |

To repeat the copy at once, change the ConfigMap:

```sh
kubectl -n postgres annotate configmap platform-db-shop-owner resync="$(date +%s)" --overwrite
```

### What the app sees

The kubelet needs up to 90 seconds to refresh the mounted files, and the process up to 15 seconds to read them.
Both logins work in that time, so new connections, a growing pool and a pod that starts do not fail. Open
connections keep the old login until `database.max_lifetime` ends them. Every pooled connection needs such a
limit, well below three hours. One that is still open when its login rotates makes PgBouncer log in with the old
password, and PgBouncer then also refuses the next new connections of that login.

Three cases still refuse new logins until the pod has the new file. In each of them the login that a pod uses
gets a new password:

- someone rotates it by hand, see below,
- the CNPG operator is down for longer than the distance between the two rotations and then catches up on both,
- the two schedules meet after more than eleven years.

A pod that started before its placeholder was filled mounts the volume at the kubelet's next try, at most about
two minutes later.

## Rotate now

Rotate the login that the copy does not hold. The pods then move to it, and the login they used is free.

```sh
kubectl -n shop-prod get secret platform-db-shop-owner -o jsonpath='{.data.username}' | base64 -d
kubectl -n postgres annotate databaserole shop-owner-a cnpg.io/rotatePassword=now --overwrite  # if it printed ..._b
```

Run the first command again. Once it prints the other login, wait 35 minutes and rotate the login that it printed
before. The pods read the new login within two minutes, but a connection through the pooler keeps the old one until
`database.max_lifetime`, 30 minutes by default, and fails if PgBouncer has to log in again for it. Always rotate both
within an hour. A single one shifts its schedule against the other, and the two can then fall on the same time.

- **The username stays the same.** The login in the copy was rotated less than three hours ago and still expires
  last. Wait until the three hours are over and rotate the other one again. After a leak, rotate the one in the
  copy at once. New logins then fail for up to two minutes.
- **A scheduled rotation is near.** `status.password.expiration` of the login in the copy, minus 168 hours, is
  the time of its next rotation. If that is less than 35 minutes away, let it pass first. Otherwise it can hit
  pods and pooled connections that have not moved yet.

## Offboarding

Remove the kustomization from the platform repository. Flux deletes the copy, the Roles and RoleBindings and the
CNPG objects. With the `DatabaseRole`, CNPG deletes the generated Secret.

`databaseRoleReclaimPolicy: retain` and `databaseReclaimPolicy: retain` keep the roles and the data in PostgreSQL.
Each login keeps its last password and works until the `VALID UNTIL` date that CNPG set, at most 31 days later.
Close both at once from a superuser session, end their open sessions, and drop the database and the three roles when the data may go.
PgBouncer keeps idle connections for ten minutes, and `DROP DATABASE` refuses until then.

```sql
ALTER ROLE shop_owner_a NOLOGIN PASSWORD NULL;
ALTER ROLE shop_owner_b NOLOGIN PASSWORD NULL;
SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename IN ('shop_owner_a', 'shop_owner_b');
```

If you delete only a `DatabaseRole`, the copy stays with the last password, since Kyverno never deletes it.
Delete `platform-db-shop-owner` yourself as a cluster admin or remove the whole component.
