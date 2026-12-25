# Credentials

This page lists the credentials that a product and the platform hold. For each one it says who rotates it and
how often, whether the old and the new value work at the same time, and what to do after a leak.

## Who can read what

- The holder of the root key and a copy of the database reads every secret that the product sealed, such as
  browser sessions, stored credentials and link secrets. The age of the copy does not matter, as long as the
  root key fits it. A later rotation does not protect a copy that someone already has.
- The holder of the private age key of an environment reads every `*.enc.yaml` file of that environment, and
  every earlier version in the Git history. The root key is in one of them.
- Anyone who copies a ServiceAccount token can replay it until it expires. Nobody can revoke one token.
- Whoever can read Secrets in a namespace has all of its credentials. The platform reports secrets in
  environment variables and refuses tokens that do not expire, with the Kyverno policies
  `disallow-secrets-in-env` and `deny-legacy-sa-token-secrets`.

## How a new value reaches the process

Most product credentials live in SOPS files under `deploy/gitops/<environment>/`. After a merge, Flux updates the
Secret, the kubelet updates the mounted file, and the API and the worker read it within ten seconds.
[ADR 0039](../adr/0039-secret-reload.md) describes the reload. These cases need a restart:

- `config.secretDelivery: env`,
- a key that the Secret did not have when the process started,
- a setting that is not a `LiveSecret`, which the tables below point out.

`BaukitSecretReloadRejected` fires when a process refuses a new value. Its
[runbook](../runbooks/app/secret-reload-rejected.md) says how to find the reason.

"By hand" in the tables below means that nothing rotates the credential and nothing reminds you, unless the row
names an alert. "Overlap" means that the old and the new value both work for a while.

## Product: keys in the database

| Credential | Who rotates it, how often | Overlap | After a leak |
|---|---|---|---|
| Data keys of sessions, suite links and stored credentials, in `baukit_data_keys` | The service, every 90 days. `BaukitDataKeyTooOld` fires after 100. | Yes. The old key stays until no row uses it, at least 24 hours. | `POST /admin/keys/rotate` for each ring, see [Suspected leak](../runbooks/app/root-key.md#suspected-leak). |
| Root key, Secret `<app>-data-keys` | You, once a year with `baukit keys new`. `BaukitRootKeyTooOld` fires after 365 days. | Yes, as `current` and `previous`. Keep the old one until the last backup from before the change has expired. | [Suspected leak](../runbooks/app/root-key.md#suspected-leak). A new root key alone is not enough. |
| Keys that hash erased subjects, ring `erasure_hashes` in `baukit_data_keys` | You, with `POST /admin/keys/rotate`. They never rotate on their own. | Yes. An old key stays for as long as a fence or an operation names it. | With a key and the database, someone can test whether a known subject was erased. Rotate it. Hashes from before stay testable. |
| Request hash key of the data-subject service, `DataSubjectConfig::hash_key` | Nobody. It must stay the same. | No | Someone can test guesses about stored requests. A new key breaks the link to the requests of before. |
| Receipt signing key of the data-subject service, Ed25519 | By hand | Yes. Publish the old public key as `previous` for as long as receipts need it. | Publish a new key and withdraw the old one. Receipts of the old key then no longer verify, so sign them again. See the [contract](../platform/data-subject-contract.md#5-receipts-and-key-rotation). |
| Key of the request capture, `CaptureConfig::key`. It hashes redacted values in cassettes. | By hand. Needs a restart. | No | Delete the cassettes. With the key, someone can test guesses about the redacted values. |
| Media grant signing key, `MEDIA_GRANT_SIGNING_KEY` | By hand. Needs a restart of the edge and of the backend. | Yes, with the previous key. | Rotate and leave the previous key out, so every open grant ends. See the [README](../../deploy/media-grants/README.md). |

## Product: logins to other services

| Credential | Who rotates it, how often | Overlap | After a leak |
|---|---|---|---|
| Database login of the processes on a shared cluster, Secret `platform-db-<name>-app` | CloudNativePG, each of two logins about every 23 days. Kyverno copies the one that expires last. | Yes. The pods move to the other login while the old one still works. | [Rotate both logins](../../deploy/platform/components/tenant-database/README.md#rotate-now), then end the open sessions of the leaked one with `pg_terminate_backend`. |
| Database login of the migrations on a shared cluster, Secret `platform-db-<name>-migrate` | CloudNativePG, about every 23 days. Kyverno copies it. | No. Only the migrate Job uses it, and a Job that starts within 90 seconds of the change tries again. | [Rotate it](../../deploy/platform/components/tenant-database/README.md#rotate-now), then end its open sessions with `pg_terminate_backend`. It can change every table. |
| Database password in `<APP>__DATABASE__URL`, or a role that you manage yourself | By hand, in the role and in `<app>-runtime` | No. New connections fail between the two changes. Open connections go on until `max_lifetime`. | Change it, then end the open sessions of the role with `pg_terminate_backend`. |
| Database logins of a dedicated cluster, Secret `<app>-postgres-login` for the processes and `<app>-postgres-app` for the migrate Job | By hand, the first in its SOPS file. CloudNativePG creates the second and rotates neither. | No, as above | As above |
| Database client certificates of a shared cluster, Secrets `platform-db-<name>-direct` and `-migrate-direct` | CloudNativePG, 72 hours before its 168 hours end. Kyverno copies it. `BaukitCredentialExpiring` fires when less than 25 % is left. | Yes, until the old one expires | [Cut the login off](../../deploy/platform/components/tenant-database-certificate/README.md#a-leaked-key). CloudNativePG has no revocation list. |
| Another database client certificate, `database.credentials.method: client_certificate` | Whoever issues it. It must [renew with at least a third of the lifetime left](#renew-client-certificates-early-enough). | Yes, until the old one expires | Issue a new one. The old one works until it expires, unless the role loses its login. |
| Rate-limit Redis login, in `<APP>__RATE_LIMIT__REDIS_URL` or `rate_limit.redis_credentials` | By hand | Yes on `redis-ha` with the ACL component, with two passwords for one user. The dedicated and the shared Redis have no password. | Remove the old password from the ACL. |
| Redis client certificate, Secret `redis-client`, with `rate_limit.redis_credentials.method: client_certificate` | cert-manager, 24 hours before the end of 72 hours in the [example](../../deploy/platform/redis-ha/README.md#giving-a-tenant-a-certificate). `BaukitCredentialExpiring` fires when it was not replaced. | Yes, until the old one expires | Nobody can revoke it. Remove the user from the ACL, see [When a certificate leaks](../../deploy/platform/redis-ha/README.md#when-a-certificate-leaks). |
| OAuth client secrets for the browser session, MCP introspection, account deletion and the platform client | By hand | It depends on the provider. See the [table](auth.md#authenticate-to-the-provider-and-rotate-the-credential). | Create a new one, deploy it and delete the old one at the provider. `BaukitIdentityProviderUnavailable` fires when the provider refuses the service. |
| ServiceAccount token as client assertion, `serviceAccount.projectedToken` | The kubelet, before `expirationSeconds` pass | Yes, until the old one expires | It can be replayed until it expires. Keep the lifetime short. To stop it at once, remove the subject from the client at the provider. |
| Operator tokens, `<APP>__OPS__ADMIN_TOKEN` and `<APP>__WORKER__ADMIN_TOKEN` | By hand | No | Change it. The operations port is not public. |
| Platform receiver secret, `platform.receiverSecretRef` | By hand, together with the hub | Yes, as `current` and `previous` | Write the new value into both keys and change the hub at once. The product refuses events that the hub signed with the old value. See [the steps](../platform/platform-receiver.md). |
| Hub service token, `<APP>__PLATFORM_HUB__SERVICE_TOKEN` or `<APP>__PLATFORM_CLIENT__TOKEN` | By hand, with the `service-token` command of the hub | It depends on the hub | Revoke it at the hub, then deploy a new one. |
| Webhook secrets of connected providers | By hand at the provider | Yes, while the receiver checks both keys. See [integrations](integrations.md). | Change it at the provider and remove the old key. |
| Stored OAuth tokens of your users at other services | The provider, at each refresh | It depends on the provider | Revoke them at the provider and have users connect again. |
| Link secrets between two apps | Nobody. Each link has its own. | No | Delete the link and have the user link the apps again. |
| Expo access token | By hand at Expo. Read once, so it needs a restart. | Yes, Expo accepts several | Revoke it at Expo. |

## Product: what users hold

| Credential | Who rotates it, how often | Overlap | After a leak |
|---|---|---|---|
| Browser session cookie | The service, at each refresh. A session ends after 30 days without use and after 90 days at the latest. | 10 seconds | Reuse of an old cookie ends the session. Delete the sessions of the user to end them yourself. |
| Access token of the identity provider | The provider, at the end of its lifetime | Yes | It works until it expires. MCP with introspection sees a revocation earlier. |
| Personal access token | The user. The database holds only its SHA-256 hash. | Yes, a user can have several | The user revokes it. |

## Delivery: GitHub and SOPS

| Credential | Who rotates it, how often | Overlap | After a leak |
|---|---|---|---|
| Private age key of an environment | By hand. Nothing in the repository shows its age. | Yes, while `.sops.yaml` lists both recipients | Replace the recipient, run `sops updatekeys` on each file and then change every value in the files. The old key still opens the Git history. The root key comes first, see [Suspected leak](../runbooks/app/root-key.md#suspected-leak). |
| Image pull credential, Secret `<app>-ghcr` | By hand at the registry | Yes, if the registry allows several | Revoke it at the registry. Running pods go on, and new nodes need the new one. |
| `COSIGN_PRIVATE_KEY` and `COSIGN_PASSWORD` | By hand | Not with one `deploy/cosign.pub`. Sign the images that you still promote again. | Replace `deploy/cosign.pub`, sign the pinned images again and compare their digests with the release runs. |
| `GITOPS_DEPLOY_KEY`, which may push to `main` | By hand | Yes, GitHub accepts several deploy keys | Delete the key in GitHub first. Then read the commits that it pushed. |
| `LAB_REGISTRY_TOKEN`, `PRODUCT_SETUP_KEY` | By hand | It depends on the service | Revoke it where it was created. |

The workflows push images to GHCR with the token of the job, which ends with the job. The release of baukit itself
publishes to crates.io and npm through trusted publishing and stores no registry token.

## Platform

| Credential | Who rotates it, how often | Overlap | After a leak |
|---|---|---|---|
| Root age key, Secret `flux-system/sops-age` | By hand. Keep a copy outside the cluster, because nothing can restore it. | Yes. The Secret can hold several identities. | Replace it, encrypt every platform file again and change every value in them. It also opens the age keys of the tenants. |
| Age key of a tenant, named by `sopsSecretName` | By hand, see the [tenant README](../../deploy/platform/components/tenant/README.md#per-tenant-sops-key) | Yes, as above | As for the age key of an environment |
| Git credential of Flux, `flux-system/flux-system` | By hand. With `flux bootstrap github` it is a deploy key. | Yes, GitHub accepts several | Delete it in GitHub and bootstrap again. [BaukitFluxSourceFetchFailing](../runbooks/platform/flux-source-fetch-failing.md) covers a refused one. |
| k3s server token, `/etc/baukit/k3s/token` | By hand, with [`k3s token rotate`](https://docs.k3s.io/cli/token) and a restart of each server | No. A snapshot from before needs the old token. | Rotate it. With a snapshot it opens the cluster's CA keys, so rotate those too. |
| k3s client and server certificates | k3s, [at a start within 120 days of their end](https://docs.k3s.io/cli/certificate). They last 365 days. Restart each node at least once in that time. | Yes | `k3s certificate rotate`. For an admin kubeconfig, rotate the CA, because Kubernetes cannot revoke a client certificate. |
| k3s CA certificates | By hand, every 10 years, with `k3s certificate rotate-ca` | Only when the old root signs the new one | Rotate to a new root. Every node and kubeconfig then needs it. |
| Key that encrypts Secrets in etcd | By hand, with [`k3s secrets-encrypt`](https://docs.k3s.io/cli/secrets-encrypt) | Yes, during the rotation | Rotate it, then change the Secrets if an etcd copy leaked too. |
| Hetzner Cloud token, `kube-system/hcloud` | By hand | Yes, Hetzner accepts several | Delete it at Hetzner. It can change servers and volumes. |
| Tailscale OAuth client, `operator-oauth` | By hand | Yes, Tailscale accepts several | Delete the client at Tailscale and check the devices it added. |
| TLS certificates of public hosts | cert-manager. `BaukitCertManagerCertificateExpiringSoon` fires when a renewal fails. | Yes | Delete the certificate's Secret for a new key and revoke the old certificate at the CA. |
| DNS or account credentials of the ACME issuer | By hand, in your overlay | It depends on the provider | Revoke them at the provider. |
| Certificates between the Barman plugin and CloudNativePG | cert-manager, 15 days before the end of 90 days | Yes | Delete their Secrets. |
| Server, client and replication certificates of a PostgreSQL cluster | CloudNativePG, 7 days before the end of 90 days | Yes | Delete their Secrets. The operator issues new ones. |
| Passwords of the two app logins per product, Secrets `<name>-app-a-password` and `-b-password` in `postgres` | CloudNativePG, about every 23 days each | Yes, between the two logins | [Rotate both](../../deploy/platform/components/tenant-database/README.md#rotate-now), the one that the copy does not hold first. |
| Passwords of `product-db-credentials` and `keycloak-db-credentials` | By hand. PostgreSQL has one password per role. | No | Change the Secret of the role and that of the client. |
| Object store keys, `postgres-backup-credentials`, `rustfs-root` | By hand | It depends on the store. The RustFS of the platform uses one root login. | Change them and check the bucket. Whoever has them reads the database backups. |
| Redis passwords, Secret `redis-ha-acl` | By hand, see the [README](../../deploy/platform/redis-ha/README.md#changing-users-without-a-restart) | Yes, with two passwords per user. [BaukitRedisAclLoadFailing](../runbooks/platform/redis-acl-load-failing.md) fires when Redis refuses the file. | Remove the old password. The connections of a changed user close. |
| Redis server certificate, Secret `platform-redis/redis-server-tls` | cert-manager, 30 days before the end of 90 days. Redis loads it without a restart. [BaukitRedisCertificateLoadFailing](../runbooks/platform/redis-certificate-load-failing.md) fires when it cannot. | Yes | Delete its Secret for a new key. Nobody can revoke the old one, so someone in the path can pose as Redis until it expires. |
| CA key of the Redis certificates, Secret `cert-manager/redis-ca` | cert-manager renews the certificate one year before the end of ten and keeps the key. A new key is by hand. | No. Connections fail until clients and servers have the new CA. | Whoever has it can log in as any Redis user and pose as the server. See [When a certificate leaks](../../deploy/platform/redis-ha/README.md#when-a-certificate-leaks). |
| Keycloak admin, `keycloak-bootstrap-admin` | By hand, in Keycloak and in the Secret. The realm import logs in with it. | No | Change it, then end the admin sessions and read the admin events. |
| Keycloak client secrets, `keycloak-realm-secrets` | By hand. The realm import applies them. | Only with a [rotation policy](auth.md#let-keycloak-accept-two-secrets) | Change it here and in the product. |
| Signing keys of a Keycloak realm | By hand in Keycloak | Yes. Set the old key to passive until the last token it signed has expired. | Disable the old key at once. Every user signs in again. |
| Grafana admin, `grafana-admin` | By hand. The base keeps no Grafana database, so a restart of the pod applies it. | No | Change it and restart Grafana. |
| Grafana viewer token, `grafana-agent-viewer` | `observe-forward.sh`, when Grafana no longer knows the old one | No | Restart Grafana and run the script again. The token only reads. |
| Alertmanager receivers, `alertmanager-routing` | By hand at the receiver | It depends on the receiver | Revoke it. Someone could send false alerts. |
| PostHog, `posthog-secrets` and `posthog-object-storage` | By hand. Needs a restart. | No | Change the passwords. A new `posthog-secret` ends every PostHog session. |

The scripts for the local cluster make random passwords for it and keep them in one file with mode `0600`.

## Renew client certificates early enough

`BaukitCredentialExpiring` watches the client certificates that a process loads for PostgreSQL and Redis. It fires
when less than 25 % of the lifetime is left, or less than 5 % when the lifetime is shorter than a day. Renew such a
certificate with at least a third of its lifetime left. Otherwise the alert fires in every cycle.

cert-manager's default does that. CloudNativePG's default does not: a `DatabaseRole` with `clientCertificate` and no
further settings gets 90 days and a renewal 7 days before the end. Set both values:

```yaml
clientCertificate:
  duration: 168h
  renewBefore: 72h
```

## After a leak

1. Find out what leaked and since when. A leaked Secret means each value in it. A leaked age key means each file
   that it opens.
2. Revoke at the source first, if the source can. A new value in the Secret does not stop the old one.
3. Replace the value, and check that the process uses it with `secret_reloads_total{outcome="changed"}`.
4. End what was made with it, such as sessions, open database connections and tokens.
5. Write down which copies, such as backups, snapshots and the Git history, the old value still opens.

Users may have to be told when their data was readable.
