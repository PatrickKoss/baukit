# Tenant database certificate component

Adds a third login to the database of [`components/tenant-database`](../tenant-database/README.md), one that
proves itself with a client certificate and has no password. Use it for the processes that connect to PostgreSQL directly,
which are the worker, the migrations and the seed Job. The API goes through the pooler and keeps its password.

The component is optional. Put it next to the other one. Both read the same ConfigMap `baukit-tenant-database`:

```yaml
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
resources:
  - tenant-database.yaml
components:
  - ../../baukit/deploy/platform/components/tenant-database
  - ../../baukit/deploy/platform/components/tenant-database-certificate
```

| Object | Namespace | What it is |
|---|---|---|
| `DatabaseRole` `shop-direct` | `postgres` | login `shop_direct`, member of `shop` and `baukit_tenants_cert`, at most 13 connections |
| Role and RoleBinding `shop-direct-certificate` | `postgres` | Kyverno may `get` the one Secret `shop-direct-client-cert` that CNPG writes |
| Secret `platform-db-shop-direct` | tenant | the copy, with the keys `username`, `tls.crt` and `tls.key` |
| Role and RoleBinding `platform-db-shop-direct` | tenant | Kyverno may `get` and `update` the one copy |
| ConfigMap `platform-db-shop-direct` | `postgres` | Kyverno changes it every hour to repeat a missed copy |

## Use it in the app

```yaml
backing:
  postgres:
    mode: shared
    passwordSecretRef:
      name: platform-db-shop-owner
    shared:
      directUrlSecretRef:
        name: shop-db-direct  # postgres://postgres-cluster-rw.postgres.svc:5432/shop?sslmode=require
      clientCertificateSecretRef:
        name: platform-db-shop-direct
```

The login has 13 of the database's 25 connections, which is what the pooler leaves. An API that listens for
notifications with `database.listen_url` has one login for both connections. It uses the pooler, so its listener
keeps the password too.

## What PostgreSQL accepts

`pg_hba` in `postgres-cluster` lets a member of `baukit_tenants_cert` in only over TLS, with a certificate whose
common name is the login, and only to the database named like a role it belongs to. It rejects every other attempt,
so a password on `shop_direct` is of no use. The role can set one, but `pg_hba` never asks for it.
`e2e/tests/database-certificate` shows each refusal next to a login that works.

The two password logins are not members of that group. The certificate narrows what a stolen worker file can do. It does not
take the password away from the product, because the API needs it.

## Renewal

CNPG issues the certificate for 168 hours and renews it 72 hours before the end. The Kyverno policy
`copy-database-certificate` copies the new one, the kubelet refreshes the mounted files and the process reads them
for its next connection. The old certificate works until it expires, so nothing has to happen at the same moment.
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
   `pg_hba` without a restart. The lines may arrive before the group role. PostgreSQL matches no login
   to a group that does not exist.
2. Update `kyverno-policies`, which brings `copy-database-certificate`.
3. Add the component. Wait until the copy has its three keys:
   `kubectl -n shop-prod get secret platform-db-shop-direct -o jsonpath='{.data.username}'`.
4. Set `clientCertificateSecretRef` in the app chart. A pod that starts before the copy is filled waits in
   `ContainerCreating`, and its event names the Secret.

The component does not work before step 1. CNPG cannot add the login to a group that does not exist, and without the
lines PostgreSQL asks the login for a password that it does not have.

## A leaked key

CNPG manages no revocation list. Whoever has `tls.key` and a network path to `postgres-cluster-rw` reads and changes the
product's whole database until the certificate expires, at most 168 hours. Other databases refuse the login.

### Cut the login off

This hits one product and takes effect at the next login. Change the `DatabaseRole` in the platform repository, or
suspend its Flux Kustomization first, because Flux reverts a change by hand:

```sh
kubectl -n postgres patch databaserole <name>-direct --type json -p '[
  {"op": "replace", "path": "/spec/login", "value": false},
  {"op": "remove", "path": "/spec/clientCertificate"}]'
```

Both fields change together, because CNPG refuses a client certificate on a role without login. Open sessions stay,
so end them:

```sql
SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = '<database>_direct';
```

The worker and the migrations cannot connect from then on. Take `clientCertificateSecretRef` out of the chart values
to move them to the password login. The API does not notice.

Do not set `login: true` again before the leaked certificate has expired. It works again at once.

### Replace the client CA

Do this when the login has to come back before the old certificate expires, or when the CA key itself leaked. It
hits every client of the cluster.

```sh
kubectl -n postgres delete secret postgres-cluster-ca
```

CNPG creates a new CA with a new key. The same Secret is the CA of the server certificate, so CNPG replaces that one
too. Then it issues every client certificate again.

## Offboarding

Take `clientCertificateSecretRef` out of the chart values first, then remove the component. Flux deletes the
`DatabaseRole`, the copy and Kyverno's rights. `databaseRoleReclaimPolicy: retain` keeps the role in PostgreSQL, and
its last certificate works until it expires. Close it at once from a superuser session:

```sql
ALTER ROLE shop_direct NOLOGIN;
```
