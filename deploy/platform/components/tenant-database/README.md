# Tenant database component

Gives one product a database on the shared `postgres-cluster`, two logins for its processes, one login for its
migrations, and copies of the current passwords in the product's namespace. CNPG generates and rotates the passwords.
Only the migration login can change tables. Use the component once per database, from the platform
repository, in a kustomization of its own without `namespace:`, because its objects live in two namespaces:

```yaml
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
resources:
  - tenant-database.yaml  # ConfigMap baukit-tenant-database, see below
components:
  - ../../baukit/deploy/platform/components/tenant-database
  - ../../baukit/deploy/platform/components/tenant-database-group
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
  database: shop        # PostgreSQL database and prefix of its roles, with underscores
  appRole: shop_app     # group of the app logins, `<product>_app`, the same in every environment
```

`appRole` does not follow `database`, because the product's migrations grant rights to it by name. A cluster can hold
two environments of a product, such as databases `shop_staging` and `shop_prod`. Both set `appRole: shop_app`, and only
one of them lists `tenant-database-group`, because CNPG lets one `DatabaseRole` manage a role. The group has no rights
of its own, and `pg_hba` admits each login only to its own database. No database may be named like an `appRole`, or its
members get in there.

| Object | Namespace | What it is |
|---|---|---|
| `DatabaseRole` `shop-database` | `postgres` | role `shop` without login and without rights. `pg_hba` admits its members to the database |
| `DatabaseRole` `shop-schema` | `postgres` | role `shop_schema` without login. It owns the database, its schema and its tables |
| `DatabaseRole` `shop-app-group` | `postgres` | role `shop_app` without login. The migrations grant it what the app needs. From `tenant-database-group` |
| `DatabaseRole` `shop-app-a`, `shop-app-b` | `postgres` | logins `shop_app_a` and `shop_app_b`, members of `shop` and `shop_app`, generated passwords |
| `DatabaseRole` `shop-migrate` | `postgres` | login `shop_migrate`, member of `shop` and `shop_schema`, at most 2 connections, generated password |
| `Database` `shop` | `postgres` | the database, at most 30 connections of all logins together. `shop_app` may connect |
| Role and RoleBinding `shop-database-passwords` | `postgres` | Kyverno may `get` the three generated Secrets |
| Secret `platform-db-shop-app` | tenant | the copy for the processes, with the keys `username` and `password` of one app login |
| Secret `platform-db-shop-migrate` | tenant | the copy for the migrate Job, with the same two keys |
| Role and RoleBinding `platform-db-shop-passwords` | tenant | Kyverno may `get` and `update` the two copies |
| ConfigMaps `platform-db-shop-app`, `platform-db-shop-migrate` | `postgres` | Kyverno changes them every hour to repeat a missed copy |

The tenant namespace needs the labels of [`components/tenant`](../tenant/README.md) and
`baukit.dev/postgres-client: "true"`. Two tenants cannot share a `name`, because the objects in `postgres` would
collide in the build or in Flux.

## What each login can do

| | `shop_app_a`, `shop_app_b` | `shop_migrate` |
|---|---|---|
| Read and change rows | yes, with the rights that a migration granted to `shop_app` | yes |
| Create, alter, drop or truncate a table | no | yes, as `shop_schema` |
| Read `_sqlx_migrations` | no | yes |
| Set database defaults such as timeouts | no | yes, as `shop_schema` |
| Create a temporary table | yes, `PUBLIC` keeps that right | yes |

A new database has no grants. The product's migrations write them once, in `0031_app_role_grants.sql` of a generated
product, and the default privileges cover every table that a later migration creates:

```sql
GRANT USAGE ON SCHEMA public TO shop_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO shop_app;
GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO shop_app;
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO shop_app;
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT USAGE, SELECT ON SEQUENCES TO shop_app;
REVOKE ALL ON _sqlx_migrations FROM shop_app;
```

The generated migration also narrows three tables, when the product has them. The app login changes only the column
`payload` of `baukit_audit_entries`, for the audit purge. It deletes nothing from `baukit_audit_heads` and updates
nothing in `consent_records`. It keeps `DELETE` on `baukit_audit_entries`, which the purge needs, so the login can delete
audit entries. To rule that out, run the purge with a second login, see the
[README of baukit-audit](../../../../rust/crates/baukit-audit/README.md). `baukit check` fails when a migration gives
an app login more than this on one of these tables. A later migration that creates such a table needs its own `REVOKE`.

`ALTER DEFAULT PRIVILEGES` covers only tables of the role that ran it. Migrations therefore act as `shop_schema`.
`baukit_ops::connect_for_migrations`, which every generated `migrate` binary uses, does that on its own. Another tool
runs `SET ROLE shop_schema` at the start of its session. Migrations need a direct connection, see
`backing.postgres.shared.directUrlSecretRef` of the app chart.

If you narrow the grants by table or column, leave the app login `SELECT` on the whole of `platform_entitlement_cache`. The
backend reads its `xmin`, which a grant on single columns does not cover. A backend built with the trace feature
creates `baukit_trace_events` in its migrate step, so its processes need no `CREATE` either.

`lint/database_roles.py` reads the built kustomization and fails when an app login is a member of the owner, also
through another role. It cannot see a `GRANT` that someone ran on the cluster. This query can. It must return no row:

```sql
-- app logins that act as the owner of the database
SELECT rolname FROM pg_roles
WHERE rolcanlogin AND NOT rolsuper AND rolname NOT IN ('shop_migrate', 'shop_migrate_direct')
  AND pg_has_role(oid, 'shop_schema', 'MEMBER');
```

## Two logins

PostgreSQL keeps one password per role, so a rotation ends the old password at once, while a pod needs up to two
minutes to read the new one. With two app logins nobody has to wait. The copy holds the login whose password expires
last. When CNPG rotates the other one, that one expires last, and the copy changes to it. The old login keeps
its password until its own rotation, so a pod with the old file goes on.

CNPG rotates `shop_app_a` every 552 hours and `shop_app_b` every 555 hours. They are created together, so
the first two rotations are three hours apart and every later pair three hours further. A missed copy is
repaired within an hour, long before the next rotation. After more than eleven years the two meet again, and one
rotation then has the gap of a single login. `lint/test_tenant_database.py` plays ten years through. Keep
the two `duration` values different if you patch them.

The migration login is a single one, because only a Job uses it, for seconds. CNPG rotates it every 552 hours and
its copy follows within seconds. A Job that starts in the up to 90 seconds before the kubelet has the new file fails its login,
and `backoffLimit` starts it again.

The database refuses a connection beyond 30, whichever login asks. Each app login has the same limit. Only the
migration login can raise the limit of the database.

## Database timeouts

PgBouncer drops the client's startup options, and neither `DatabaseRole` nor `Database` has a field for such
settings. Set the default timeouts of `baukit-config` on the database once, over a direct connection with the
migration login. They hold for every login, and a rotation keeps them.

```sh
psql "host=postgres-cluster-rw.postgres dbname=shop user=shop_migrate sslmode=require" \
  -c "SET ROLE shop_schema" \
  -c "ALTER DATABASE shop SET statement_timeout = '29s'" \
  -c "ALTER DATABASE shop SET lock_timeout = '5s'" \
  -c "ALTER DATABASE shop SET idle_in_transaction_session_timeout = '60s'"
```

## Use it in the app

Set `backing.postgres.passwordSecretRef.name: platform-db-shop-app` and
`backing.postgres.shared.migration.passwordSecretRef.name: platform-db-shop-migrate` in the app chart and take the login
out of the database URLs. "Rotated database passwords" in the chart's README shows the values.

The worker and the migrations can log in with a client certificate instead. See
[`components/tenant-database-certificate`](../tenant-database-certificate/README.md).

## How the copy works

1. Flux creates `platform-db-shop-app` empty. The annotation `kustomize.toolkit.fluxcd.io/ssa: IfNotPresent`
   keeps Flux from applying it again, so Flux does not revert the copy.
2. CNPG writes a password into `shop-app-a-password` or `shop-app-b-password`. Its operator sets
   `status.password.expiration` on the `DatabaseRole`, and its instance manager runs `ALTER ROLE` and then sets
   `status.secretResourceVersion`. Either field can come first.
3. Each of the two changes triggers the policy `copy-database-credentials`. It picks the login whose
   `status.password.expiration` is later, and copies it only when the status names the current version of its
   Secret, so the copy never has a password that PostgreSQL does not accept yet. Until then the copy keeps the
   login it has. Only an empty copy takes the other login meanwhile.

`platform-db-shop-migrate` works the same way with one login.

The policy reads both roles each time, so the order of their status changes does not matter, and a copy never
goes back to the older login.

An empty `platform-db-*` Secret is a trigger too. A copy that someone deleted is filled when Flux creates it
again, not at the next rotation. The annotation `baukit.dev/credentials-namespace` on each login names the
target namespace, and Kyverno copies nothing if they differ. Only someone who may edit a `DatabaseRole` in
`postgres` can change it. The policy `protect-platform-database-credentials` keeps the tenant from creating, editing or deleting a Secret, Role or
RoleBinding whose name starts with `platform-db-`.

Every hour and at each start of its background controller, Kyverno runs the policy
`resync-database-credentials`. It changes a value in the ConfigMap `platform-db-shop-app` in `postgres`, and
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
kubectl -n postgres annotate configmap platform-db-shop-app resync="$(date +%s)" --overwrite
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
kubectl -n shop-prod get secret platform-db-shop-app -o jsonpath='{.data.username}' | base64 -d
kubectl -n postgres annotate databaserole shop-app-a cnpg.io/rotatePassword=now --overwrite  # if it printed ..._b
```

Run the first command again. Once it prints the other login, wait 35 minutes and rotate the login that it printed
before. The pods read the new login within two minutes, but a connection through the pooler keeps the old one until
`database.max_lifetime`, 30 minutes by default, and fails if PgBouncer has to log in again for it. Always rotate both
within an hour. A single one shifts its schedule against the other, and the two can then fall on the same time.

The migration login needs no order: `kubectl -n postgres annotate databaserole shop-migrate cnpg.io/rotatePassword=now
--overwrite`. Do it when no migrate Job runs.

- **The username stays the same.** The login in the copy was rotated less than three hours ago and still expires
  last. Wait until the three hours are over and rotate the other one again. After a leak, rotate the one in the
  copy at once. New logins then fail for up to two minutes.
- **A scheduled rotation is near.** `status.password.expiration` of the login in the copy, minus 168 hours, is
  the time of its next rotation. If that is less than 35 minutes away, let it pass first. Otherwise it can hit
  pods and pooled connections that have not moved yet.

## Move a database whose logins own the schema

Before baukit 0.52.0 the component had the logins `shop_owner_a` and `shop_owner_b`, which acted as `shop`, the owner of
the database. The order below refuses no query of a running pod. Every step can run again after an interruption and ends in the same
state. Replace `shop` in the examples. The commands need a superuser session, which only a cluster admin has:

```sh
superuser() {
  primary=$(kubectl -n postgres get cluster postgres-cluster -o jsonpath='{.status.currentPrimary}')
  kubectl -n postgres exec -i "$primary" -c postgres -- \
    psql -X -v ON_ERROR_STOP=1 -v database=shop -v app_role=shop_app -d shop "$@"
}
```

Take a backup first. Steps 1 and 2 belong together, so have the change of step 2 ready. Start no release and change
nothing else on the CNPG objects until step 2 is done.

1. **Move the ownership.** `superuser <move-owner.sql`. In one transaction, the script creates `shop_schema` and `shop_app`, makes `shop`
   a member of `shop_schema` and gives everything that `shop` and its logins own to `shop_schema`, also the database.
   The old logins keep every right through `shop`. The script waits at most 5 seconds for a lock on a table and changes
   nothing if it does not get it. Run it again then, at a quiet time.
   *Done when* `superuser -c '\dt'` and `superuser -c '\l shop'` name `shop_schema` as the owner.
2. **Tell CNPG.** Set `spec.owner: shop_schema` on the `Database` with a patch in your kustomization, still with the
   old component. CNPG writes the owner whenever the `Database` changes, and at once if its last try failed. Until
   this step it would write `shop` again, and later migrations would then create tables as `shop`.
   *Done when* `kubectl -n postgres get database shop -o jsonpath='{.spec.owner} {.status.applied}'` prints
   `shop_schema true` and the two commands of step 1 still name `shop_schema`. If they name `shop`, run step 1 again.
3. **Release the grants.** Deploy the product with a migration that runs the grants above, still with the owner login. It acts
   as `shop_schema`, so the default privileges belong to that role.
   *Done when* `superuser -c '\ddp'` lists `shop_schema` as the owner and `shop_app` in the access privileges. If it lists
   `shop`, step 2 was not done. Do steps 1 and 2, then run the statements again in a new migration.
4. **Switch the logins.** Update `kyverno-policies` before this. Add `appRole` and `tenant-database-group`, take the new component, remove the patch of
   step 2, and set the two chart values from "Use it in the app" in the same commit. Flux removes the copy
   `platform-db-shop-owner`. Running pods keep their files, but a pod of the old release that starts after that waits
   for the missing Secret until the new release replaces it.
   *Done when* the release is healthy and
   `superuser -c "SELECT DISTINCT usename FROM pg_stat_activity WHERE datname = 'shop'"` lists no `shop_owner_*` login.
   The pooler keeps an old connection for up to 30 minutes.
5. **Take the owner's rights away.** `superuser <finish-move.sql`. The app logins are members of `shop`, so until now they
   still had them. The script stops with a message if steps 1 to 3 are not done, and else runs `REVOKE shop_schema FROM shop`.
   *Done when* the query in "What each login can do" returns no row.
6. **Drop the old logins.** `superuser -c 'DROP ROLE IF EXISTS shop_owner_a, shop_owner_b'`. PostgreSQL refuses while one of them owns something.
   *Done when* `superuser -c '\du shop_owner*'` lists nothing.

Do not change the `DatabaseRole` `shop-database` before step 5. CNPG then removes every membership that its spec does
not name, also the one from step 1, and the old logins lose their rights. The new component leaves that object as it
was. The first apply after its creation does change it, because CNPG drops the fields that are `false` when it adds its
finalizer. So start only when Flux has applied the object twice.
`kubectl -n postgres get databaserole shop-database -o jsonpath='{.spec.createdb}'` then prints `false` instead of nothing.
If the old logins get `permission denied` between steps 1 and 5, run step 1 again. It brings the membership back.

**Going back.** After step 5, `superuser -c 'GRANT shop_schema TO shop'` gives the app logins the owner's rights again within one statement,
without a deployment. Before step 6 you can also put the old chart value `platform-db-shop-owner` and the old component
back, with the patch of step 2 and that grant. Never give the ownership back to `shop`.

A product with `tenant-database-certificate` moves at the same time. `shop_direct` stays and loses the owner's rights in step 5.
Its migrate Job needs `migration.clientCertificateSecretRef` in step 4.

## Offboarding

Remove the kustomization from the platform repository. Flux deletes the copy, the Roles and RoleBindings and the
CNPG objects. With the `DatabaseRole`, CNPG deletes the generated Secret.

`databaseRoleReclaimPolicy: retain` and `databaseReclaimPolicy: retain` keep the roles and the data in PostgreSQL.
Each login keeps its last password and works until the `VALID UNTIL` date that CNPG set, at most 31 days later.
Close them at once from a superuser session that is not connected to the database itself, and end what is open:

```sql
ALTER ROLE shop_app_a NOLOGIN PASSWORD NULL;
ALTER ROLE shop_app_b NOLOGIN PASSWORD NULL;
ALTER ROLE shop_migrate NOLOGIN PASSWORD NULL;
SELECT pg_terminate_backend(pid, 10000) FROM pg_stat_activity WHERE datname = 'shop';
```

The product must be gone before the last statement. It also ends the connections that PgBouncer keeps for ten minutes after
the last client left. While one of them is open, PostgreSQL refuses `DROP DATABASE` with "is being accessed by other
users". With `tenant-database-certificate`, close its two logins first, see "Offboarding" there.

Drop the database and its roles when the data may go. The database goes first, because its owner and the group with rights
in it cannot be dropped before:

```sql
DROP DATABASE shop;
DROP ROLE shop_app_a, shop_app_b, shop_migrate, shop_schema, shop;
DROP ROLE shop_app;
```

Leave out the last statement while another environment of the product uses the group `shop_app`.

If you delete only a `DatabaseRole`, the copy stays with the last password, since Kyverno never deletes it.
Delete the copy yourself as a cluster admin or remove the whole component.
