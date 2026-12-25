# Tenant database certificate component

Adds two logins to the database of [`components/tenant-database`](../tenant-database/README.md) that prove
themselves with a client certificate and have no password. `shop_direct` is for the processes that connect to PostgreSQL
directly, which are the worker and the seed Job. It has the rights of the app logins and cannot change tables.
`shop_migrate_direct` is for the migrate Job. The API goes through the pooler and keeps its password.

The component is optional. Put it next to the other one. Both read the same ConfigMap `baukit-tenant-database`:

```yaml
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
resources:
  - tenant-database.yaml
components:
  - ../../baukit/deploy/platform/components/tenant-database
  - ../../baukit/deploy/platform/components/tenant-database-group
  - ../../baukit/deploy/platform/components/tenant-database-certificate
```

| Object | Namespace | What it is |
|---|---|---|
| `DatabaseRole` `shop-direct` | `postgres` | login `shop_direct`, member of `shop`, `shop_app` and `baukit_tenants_cert`, at most 12 connections of the database's 30 |
| `DatabaseRole` `shop-migrate-direct` | `postgres` | login `shop_migrate_direct`, member of `shop`, `shop_schema` and `baukit_tenants_cert`, at most 2 connections |
| Role and RoleBinding `shop-direct-certificates` | `postgres` | Kyverno may `get` the two Secrets `shop-direct-client-cert` and `shop-migrate-direct-client-cert` that CNPG writes |
| Secrets `platform-db-shop-direct`, `platform-db-shop-migrate-direct` | tenant | the copies, with the keys `username`, `tls.crt` and `tls.key` |
| Role and RoleBinding `platform-db-shop-certificates` | tenant | Kyverno may `get` and `update` the two copies |
| ConfigMaps with the names of the copies | `postgres` | Kyverno changes them every hour to repeat a missed copy |

## Use it in the app

```yaml
backing:
  postgres:
    mode: shared
    passwordSecretRef:
      name: platform-db-shop-app
    shared:
      directUrlSecretRef:
        name: shop-db-direct  # postgres://postgres-cluster-rw.postgres.svc:5432/shop?sslmode=require
      clientCertificateSecretRef:
        name: platform-db-shop-direct
      migration:
        clientCertificateSecretRef:
          name: platform-db-shop-migrate-direct
```

`shop_direct` has at most 12 connections, which two worker pods with a pool of 5 and a listener each take during a
rollout. The app chart sets that pool size, see "Connection budget" in
[`postgres-cluster`](../../postgres-cluster/README.md#connection-budget). Run `lint/connection_budget.py` on your
rendered release after you change the pool, the replicas or the surge. Beyond the limit PostgreSQL refuses the login,
and the pool tries again until `acquire_timeout`, so a request waits and then fails.

An API that listens for notifications with `database.listen_url` has one login for both connections. It uses the
pooler, so its listener keeps the password too.

## What PostgreSQL accepts

`pg_hba` in `postgres-cluster` lets a member of `baukit_tenants_cert` in only over TLS, with a certificate whose
common name is the login, and only to the database named like a role it belongs to. It rejects every other attempt,
so a password on `shop_direct` is of no use. The login can set one, but `pg_hba` never asks for it.
`e2e/tests/database-certificate` shows each refusal next to a login that works.

The password logins are not members of that group. The certificate narrows what a stolen worker file can do. It does not
take the password away from the product, because the API needs it.

## Renewal

CNPG issues the certificate for 168 hours and renews it 72 hours before the end. The Kyverno policy
`copy-database-certificate` copies the new one, the kubelet refreshes the mounted files and the process reads them
for its next connection. The old certificate works until it expires, so nothing has to happen at the same moment.
PostgreSQL checks a certificate only at login, so a session that is open when its certificate expires goes on.
In a test under load with three renewals in 11 minutes, none of 19,124 requests failed, 2,640 of them new logins.
The hourly resync and the triggers are those of the password copy, see
["How the copy works"](../tenant-database/README.md#how-the-copy-works).

### Alert when the renewal stops

`BaukitCredentialExpiring` watches the certificate that the worker has loaded, so a fault in CNPG, in the copy, in
the kubelet or in the reload ends in the same alert. It fires when less than 25 % of the lifetime is left. With
168 hours that is 42 hours before the end and 30 hours after the renewal was due. If you change `duration`, keep
`renewBefore` at a third of it or more, or the alert fires before every renewal.

A product that uses the certificate only for migrations has no process that reports it. Compare the Secret with the
clock before you rely on a migration that runs seldom:

```sh
kubectl -n postgres get databaserole shop-direct -o jsonpath='{.status.clientCertificate.expiration}'
```

## Turn it on in an existing cluster

1. Update `postgres-cluster` first. It brings the group role `baukit_tenants_cert` and two `pg_hba` lines. CNPG reloads
   `pg_hba` without a restart. The lines may arrive before the group role, because PostgreSQL matches no login
   to a group that does not exist. The same update raises `max_connections`, which restarts PostgreSQL once.
2. Update `kyverno-policies`, which brings `copy-database-certificate`.
3. Add the component. Wait until the copy has its three keys:
   `kubectl -n shop-prod get secret platform-db-shop-direct -o jsonpath='{.data.username}'`.
4. Set both `clientCertificateSecretRef` values in the app chart. A pod that starts before the copy is filled waits in
   `ContainerCreating`, and its event names the Secret.

The component does not work before step 1. While the group is missing, CNPG does not create the login, and
`status.message` of the `DatabaseRole` names the missing role. CNPG tries again every 30 seconds, so the login follows
the group without another change. Without the `pg_hba` lines PostgreSQL asks the login for a password that it does
not have.

## A leaked key

CNPG manages no revocation list. Whoever has `tls.key` and a network path to `postgres-cluster-rw` reads and changes the rows of the
product's whole database, and with the key of `shop_migrate_direct` also its tables. New logins work until the certificate expires, at most 168 hours after its issue. A session
opened before that stays open until someone ends it, also after the expiry and after either step below. Other databases
refuse the login.

### Cut the login off

This hits one product. In a test PostgreSQL refused the next login 0.2 seconds after the change. Change the `DatabaseRole` in the platform repository, or
suspend its Flux Kustomization first, because Flux reverts a change by hand:

```sh
kubectl -n postgres patch databaserole <name>-direct --type json -p '[
  {"op": "replace", "path": "/spec/login", "value": false},
  {"op": "remove", "path": "/spec/clientCertificate"}]'
```

Both fields change together, because CNPG refuses a client certificate on a role without login. CNPG deletes the
certificate's Secret. Open sessions stay, so end them:

```sql
SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = '<database>_direct';
```

The worker cannot connect from then on, or the migrations if you patched `<name>-migrate-direct`. Take `clientCertificateSecretRef` out of the chart values
to move them to the password login. The API does not notice.

Do not set `login: true` again before the leaked certificate has expired. The old certificate then works at once.

### Replace the client CA

Do this when the login has to come back before the old certificate expires, or when the CA key itself leaked. It
hits every client of the cluster.

```sh
kubectl -n postgres delete secret postgres-cluster-ca
```

CNPG creates a new CA with a new key. The same Secret is the CA of the server certificate, so CNPG replaces that one
too. Then it issues every client certificate again. PostgreSQL reloads the files and does not restart. Open sessions
stay, so end them as above.

Two tests with one product give these times, the longer of the two, counted from the deletion:

| What | Time |
|---|---|
| CNPG has the new CA and the new certificates | 0.1 seconds |
| The copy in the tenant namespace is new | 2 seconds |
| PostgreSQL refuses the old certificate | about 2 seconds |
| The worker pod reads its new certificate | 62 seconds |
| The last failed certificate login | 64 seconds |

Every new certificate login of every product fails in between, also the one of a migration. The kubelet's refresh of
the mounted files takes most of that time, so plan for two minutes. Password logins, direct and through the pooler,
did not fail, and neither did the pooler's own login.

## Offboarding

Take `clientCertificateSecretRef` out of the chart values first, then remove the component. Flux deletes the
`DatabaseRole`s, the copies and Kyverno's rights. `databaseRoleReclaimPolicy: retain` keeps the roles in PostgreSQL, and
their last certificates work until they expire. Close them at once from a superuser session, and end what is open:

```sql
ALTER ROLE shop_direct NOLOGIN;
ALTER ROLE shop_migrate_direct NOLOGIN;
SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename IN ('shop_direct', 'shop_migrate_direct');
```

`DROP ROLE shop_direct, shop_migrate_direct` removes them. When the whole product leaves, do that after the `DROP DATABASE` in
"Offboarding" of `../tenant-database`.
