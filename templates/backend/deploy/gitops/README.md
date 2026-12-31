# GitOps environments

Flux applies `testing/` and `production/` as the tenant's `flux-reconciler`, which holds `admin` in
the tenant namespace only. Both overlays share `base/`, which holds the HelmRelease of the baukit
chart, its tenant-local `GitRepository/baukit` source and one HTTPRoute per Service. Each route attaches
to its listener (`api`{% if context.web %} or `web`{% endif %}) of the product Gateway named after the environment's namespace, in namespace
`traefik`. The platform creates that Gateway with `deploy/platform/components/product-gateway`, with the
hosts below and the certificate for `*.{{ context.gitops.domain }}`, and it accepts routes only from that
namespace. Each Gateway has its own Traefik rate and connection budget per client. The tenant itself
(namespace, product Gateway, Flux registration, database, age identity) lives in the platform repository.

| Environment | Namespace | Host |{% if context.web %} Web host |{% endif %}
|---|---|---|{% if context.web %}---|{% endif %}
| testing | `{{ context.app_name }}-testing` | `{{ context.app_name }}-testing.{{ context.gitops.domain }}` |{% if context.web %} `{{ context.app_name }}-web-testing.{{ context.gitops.domain }}` |{% endif %}
| production | `{{ context.app_name }}-production` | `{{ context.app_name }}.{{ context.gitops.domain }}` |{% if context.web %} `{{ context.app_name }}-web.{{ context.gitops.domain }}` |{% endif %}

Testing runs one API{% if context.worker and context.web %}, one worker{% elif context.worker %} and one worker{% endif %}{% if context.web %} and one web{% endif %} pod. Production runs two{% if context.worker or context.web %} of each{% endif %}, so the chart renders a PodDisruptionBudget and a node drain keeps one pod serving. {% if context.platform %}Only the API scales through an HPA, in production with at least two pods, because Flagger runs one primary pod unless an HPA sets the count. {% else %}Neither uses an HPA. {% endif %}Both use their own database through `{{ context.app_name }}-runtime`. Traefik retries a request once when it cannot reach a pod.
{% if context.auth_oidc or (context.auth_enabled and context.web) %}The API trusts `{{ context.gitops.identity_url }}/realms/{{ context.gitops.realm }}`{% if not context.auth_oidc %} in testing and {{ "Clerk" if context.auth_clerk else "WorkOS" }} in production{% endif %}{% if context.auth_oidc %}
with the audience `{{ context.app_name }}-testing` or `{{ context.app_name }}-production`, one realm client
per environment{% endif %}.
{% endif %}
The domain, registry, identity URL and realm come from `[gitops]` in `baukit.toml`
(`domain`, `registry`, optional `identity_url` and `realm`). Change them there and regenerate, or
edit these files directly; they belong to the product.
{% if context.web %}
## Web app

The HelmRelease turns on the chart's `web` component with the `{{ context.app_name }}-web` image. The
`{{ context.app_name }}-web` HTTPRoute in `base/edge.yaml` serves it on the web host above. One image runs in
both environments. Each overlay's `environment.yaml` sets the values the image reads at start under
`web.runtime`, and the chart passes each one as `BAUKIT_WEB_<NAME>`:

| Name | testing | production |
|---|---|---|
| `API_URL` | `https://{{ context.app_name }}-testing.{{ context.gitops.domain }}` | `https://{{ context.app_name }}.{{ context.gitops.domain }}` |
{% if context.auth_oidc %}| `OIDC_ISSUER` | `{{ context.gitops.identity_url }}/realms/{{ context.gitops.realm }}` | `{{ context.gitops.identity_url }}/realms/{{ context.gitops.realm }}` |
| `OIDC_CLIENT_ID` | `{{ context.app_name }}-testing` | `{{ context.app_name }}-production` |
| `OIDC_AUDIENCE` | `{{ context.app_name }}-testing` | `{{ context.app_name }}-production` |
{% elif context.auth_clerk %}| `LOCAL_OIDC_ISSUER` | `{{ context.gitops.identity_url }}/realms/{{ context.gitops.realm }}` | not set |
| `CLERK_PUBLISHABLE_KEY` | not set | `REPLACE_ME` |
{% elif context.auth_workos %}| `LOCAL_OIDC_ISSUER` | `{{ context.gitops.identity_url }}/realms/{{ context.gitops.realm }}` | not set |
| `WORKOS_CLIENT_ID` | not set | `REPLACE_ME` |
{% endif %}
Add `POSTHOG_HOST`, `MEDIA_ORIGIN` or `SUITE_HUB_API_URL` there when the app uses them. The image
refuses to start on a missing or invalid value, so a bad value stops the rollout instead of serving a
broken app.
{% if context.auth_clerk %}Replace `REPLACE_ME` with the `pk_live_...` publishable key of the production Clerk instance.
{% elif context.auth_workos %}Replace `REPLACE_ME` with the client ID (`client_...`) of the production AuthKit environment.
{% endif %}
### Sign-in and CORS

{% if context.auth_oidc %}The web app signs in through the API's browser session routes (`/auth/session/*`). Each
overlay sets the chart's `browserSession` values to its web host: `allowedOrigins` (the chart passes it
on as `HTTP__CORS_ALLOWED_ORIGINS`, and the API then answers CORS with credentials), `redirectUris`,
`postLogoutRedirectUri` and `publicApiOrigin`. The API checks every sign-in return URL and logout
target against them. `{{ context.app_env }}__AUTH__BROWSER_SESSION__CLIENT_ID` names the same realm client as
the web app's `OIDC_CLIENT_ID`, because the API redeems the code the browser receives.

The API sets the session cookie as `__Host-{{ context.app_name }}-session` with `Secure`, `HttpOnly`,
`SameSite=Strict` and no `Domain`, so only the API host receives it. The web host and the API host
both sit under `{{ context.gitops.domain }}` and share its registrable domain, so the browser counts a call from the
web app to the API as same-site and sends the cookie. The API refuses to start when an allowed origin
is cross-site, for example when the domain is itself a public suffix.

Browser sessions need the shared rate-limit store, so both overlays list `backing/redis-dedicated`.

The realm needs one client per environment, `{{ context.app_name }}-testing` and `{{ context.app_name }}-production`, each with:

- standard flow with PKCE S256, and direct access grants off;
- the valid redirect URI and post-logout redirect URI `https://{{ context.app_name }}-web-testing.{{ context.gitops.domain }}/` or
  `https://{{ context.app_name }}-web.{{ context.gitops.domain }}/`;
- the web origin `https://{{ context.app_name }}-web-testing.{{ context.gitops.domain }}` or `https://{{ context.app_name }}-web.{{ context.gitops.domain }}`;
- an audience mapper that adds the client's own ID. Keycloak ignores the `audience` sign-in
  parameter, so the mapper is what puts the audience the API checks into the access token.

A confidential client also works. Set `{{ context.app_env }}__AUTH__BROWSER_SESSION__CLIENT_AUTH__METHOD` to
`client_secret_basic` and put its secret into `{{ context.app_name }}-runtime` as
`{{ context.app_env }}__AUTH__BROWSER_SESSION__CLIENT_AUTH__CLIENT_SECRET`.
{% else %}{% if context.auth_enabled %}Testing signs in on the lab Keycloak realm, so it needs no {{ "Clerk" if context.auth_clerk else "WorkOS" }} account. The web image
runs its local adapter because `LOCAL_OIDC_ISSUER` is set, and it accepts that value only while the
chart's `deploymentEnvironment` is `testing` or `local`. The API verifies the realm's
{{ "Clerk" if context.auth_clerk else "WorkOS" }}-shaped tokens with `AUTH__ISSUER` and `AUTH__JWKS_URI`. Sign-in runs through the API's browser
session routes (`/auth/session/*`), so the testing overlay also sets the chart's `browserSession`
values and lists `backing/redis-dedicated` for the shared rate-limit store.

The realm needs the public client `{{ context.app_name }}-web` with:

- standard flow with PKCE S256, and direct access grants off;
- the valid redirect URI and post-logout redirect URI `https://{{ context.app_name }}-web-testing.{{ context.gitops.domain }}/`;
- the web origin `https://{{ context.app_name }}-web-testing.{{ context.gitops.domain }}`;
- the protocol mappers of the same client in `keycloak/realm.json`, which add the claims the API reads.

To test against a real {{ "Clerk" if context.auth_clerk else "WorkOS" }} account instead, remove `LOCAL_OIDC_ISSUER`, `browserSession` and
`AUTH__JWKS_URI` from `testing/environment.yaml` and copy the `web.runtime` and
`config.overrides` entries of `production/environment.yaml` with the testing hosts and keys.

In production the overlay sets {% else %}Each overlay sets {% endif %}`HTTP__CORS_ALLOWED_ORIGINS` in `config.overrides` to its web origin, a JSON array such as
`'["https://{{ context.app_name }}-web{% if not context.auth_enabled %}-testing{% endif %}.{{ context.gitops.domain }}"]'`. {% if context.auth_enabled %}The web app sends its token in the `Authorization`
header and the API sets no cookie{% else %}The API sets no cookie{% endif %}, so CORS runs without credentials.
{% if context.auth_clerk %}
In the production Clerk instance, allow `https://{{ context.app_name }}-web.{{ context.gitops.domain }}/` as a redirect URL for
hosted sign-in. The API accepts only tokens whose `azp` is in `AUTH__AUTHORIZED_PARTIES`. That is the
web origin in production and the realm client `{{ context.app_name }}-web` in testing. Add your native app's
authorized parties there if it calls the API. Set the `REPLACE_ME` in `config.overrides.AUTH__ISSUER` to the
Frontend API URL of the production Clerk instance. The API refuses to start with the placeholder.
{% if context.mcp %}
Set the `REPLACE_ME` in `mcp.issuer` to the same URL. `config.overrides.MCP__REQUIRED_SCOPES` lists the scopes
every MCP token must carry. To accept only certain OAuth clients, set `MCP__OAUTH_CLIENT_IDS` there instead, a
JSON array such as `'["client_a", "client_b"]'`. List only clients that are dedicated to this API's `/mcp`.
{% endif %}{% elif context.auth_workos %}
In the production AuthKit environment, add `https://{{ context.app_name }}-web.{{ context.gitops.domain }}/` as a redirect URI and
the web origin without the trailing slash to the CORS origins. Set the `REPLACE_ME` in
`config.overrides.AUTH__ISSUER` to the production AuthKit issuer, `https://api.workos.com/` unless it has a
custom one, and in `config.overrides.AUTH__CLIENT_ID` to the same client ID as `WORKOS_CLIENT_ID`.
{% if context.mcp %}
Set the `REPLACE_ME` in `mcp.issuer` to the OAuth issuer of the AuthKit domain, such as
`https://example.authkit.app`.
{% endif %}{% endif %}{% endif %}{% endif %}{% if context.auth_enabled %}
`AUTH__MANAGE_URL` is the page on which a person changes what a connected OAuth client may do. The API names it to a
client that lacks a permission, and does not start without it.{% if context.web %} The overlays set the page of the web app.
{% else %} Set each `REPLACE_ME` to an `https` link that opens the app on that page: a universal link on iOS and an App Link on
Android. The API refuses a custom scheme such as `myapp://`, because an OAuth client shows the address to a person
who may be on another device.
{% endif %}{% endif %}
{% if context.auth_enabled %}## Root key

Secret `{{ context.app_name }}-data-keys`, the second document of `runtime-secret.enc.yaml`, holds the root key:
32 random bytes from `openssl rand -base64 32`, different in each environment. Put the same value under
`current` and `previous`. The API{% if context.worker %} and the worker{% endif %} wrap the data keys in PostgreSQL with it and do not start without it. The data keys
rotate on their own.

To change the root key, run `baukit keys new deploy/gitops/<environment>/runtime-secret.enc.yaml` with the
private age key of the environment, then commit and merge. It writes a new value under `current` and moves the
old one to `previous`. The running processes read the file again and wrap the data keys with the new root key,
without a restart. `data_key_state_changes_total{change="rewrapped"}` then rises by the number of data keys.
Leave the old value under `previous` until the last database backup from before the change has expired,
because a restored backup opens only with it. `baukit keys status` shows the age of the keys.

{% endif %}## Backing services

Each environment picks Postgres and Redis separately. The mode is one entry in that overlay's
`components` list; the chart sets env vars, pod labels and egress from it. The app sees
`{{ context.app_env }}__DATABASE__URL` and `{{ context.app_env }}__RATE_LIMIT__REDIS_URL` in every mode, so moving
between modes is that one entry plus a data migration.

| Service | Mode | Component | URL comes from |
|---|---|---|---|
| Postgres | shared (default) | none | `{{ context.app_env }}__DATABASE__URL` in `{{ context.app_name }}-runtime`, a database on the platform cluster `postgres/postgres-cluster`. See "Migrations and roles" for the logins. |
| Postgres | dedicated | `backing/postgres-dedicated` | key `uri` of Secret `{{ context.app_name }}-postgres-login`, and of the CNPG Secret `{{ context.app_name }}-postgres-app` for the migrate Job |
| Redis | off{% if not context.auth_enabled %} (default){% endif %} | none | not set |
| Redis | shared | `backing/redis-shared` | `{{ context.app_env }}__RATE_LIMIT__REDIS_URL` in Secret `{{ context.app_name }}-redis` |
| Redis | dedicated{% if context.auth_enabled %} (default){% endif %} | `backing/redis-dedicated` | the chart, pointing at its own Redis |

{% if context.auth_enabled %}The API needs Redis for its shared rate-limit store and does not start in a cluster without a Redis URL.
{% endif %}With Redis on, the API keeps its keys under `{{ context.app_env }}__RATE_LIMIT__REDIS_KEY_NAMESPACE`,
`{{ context.app_name }}-testing:` or `{{ context.app_name }}-production:`.
{% if context.worker %}The worker gets Redis only when the HelmRelease sets `worker.redis.enabled: true`.
It then gets the same URL, key namespace and network path as the API.
{% endif %}
Dedicated Postgres is a CNPG `Cluster` named `{{ context.app_name }}-postgres` in the environment's namespace,
with WAL archiving and a daily backup through the Barman Cloud plugin. A headless Service on the
instances' metrics port and a ServiceMonitor let the platform Prometheus scrape it, and the NetworkPolicy
admits Prometheus on port 9187, so the platform's CNPG alerts and dashboard cover it. Before you list the component,
replace the placeholders in `backing/postgres-dedicated/postgres.yaml`: the bucket and endpoint of the
`ObjectStore`, the node CIDR in the API server egress, and the object store egress if the store runs in
the cluster. Then create its credentials Secret without writing the keys to disk:

```sh
dir=deploy/gitops/testing/backing/postgres-dedicated
printf 'apiVersion: v1\nkind: Secret\nmetadata:\n  name: {{ context.app_name }}-postgres-backup\ntype: Opaque\nstringData:\n  ACCESS_KEY_ID: %s\n  ACCESS_SECRET_KEY: %s\n' "$key_id" "$secret" |
  sops --config deploy/gitops/.sops.yaml --encrypt --input-type yaml --output-type yaml \
    --filename-override "$dir/backup-credentials.enc.yaml" /dev/stdin > "$dir/backup-credentials.enc.yaml"
```

Create the login of the processes the same way. CNPG gives the role `{{ context.app_crate }}_app` the password from this Secret:

```sh
password=$(openssl rand -hex 32)
printf 'apiVersion: v1\nkind: Secret\nmetadata:\n  name: {{ context.app_name }}-postgres-login\n  labels:\n    cnpg.io/reload: "true"\ntype: kubernetes.io/basic-auth\nstringData:\n  username: {{ context.app_crate }}_app\n  password: %s\n  uri: postgresql://{{ context.app_crate }}_app:%s@{{ context.app_name }}-postgres-rw:5432/app\n' "$password" "$password" |
  sops --config deploy/gitops/.sops.yaml --encrypt --input-type yaml --output-type yaml \
    --filename-override "$dir/app-login.enc.yaml" /dev/stdin > "$dir/app-login.enc.yaml"
```

The Cluster carries `kustomize.toolkit.fluxcd.io/prune: disabled`, so removing the component keeps the
data. Delete the Cluster by hand once the data has moved.

Shared Redis needs the platform side first: the namespace label `baukit.dev/redis-client: "true"` and an
ACL user for the environment limited to `~{{ context.app_name }}-<environment>:*`. Then create
`backing/redis-shared/redis-secret.enc.yaml` the same way, Secret `{{ context.app_name }}-redis` with
`{{ context.app_env }}__RATE_LIMIT__REDIS_URL` set to
`redis+sentinel://<user>:<password>@redis-sentinel.platform-redis.svc:26379/mymaster`. Dedicated Redis keeps
no data; with `redis.replicas` 1 it is one pod, with an odd 3 or more it runs Sentinel.

## Migrations and roles

Two logins reach the database. The migrate Job owns the tables. The API{% if context.worker %}, the worker{% endif %} and the purges log in as
`{{ context.app_crate }}_app`, or as a member of it, and have only the rights that the migrations grant: they read and
write rows, but cannot create, alter, drop or truncate a table. `backend/migrations/0031_app_role_grants.sql`
holds the grants. A table of a later migration gets its rights from the default privileges there. Revoke what
the processes must not do in the migration that creates the table.

| Mode | Processes | Migrate Job |
|---|---|---|
| dedicated | `{{ context.app_crate }}_app`, from Secret `{{ context.app_name }}-postgres-login` | `app`, from CNPG's Secret `{{ context.app_name }}-postgres-app` |
| shared | the URL in `{{ context.app_name }}-runtime` or `backing.postgres.passwordSecretRef`, a login in the group `{{ context.app_crate }}_app` | `backing.postgres.shared.migration` of the chart |

On shared Postgres, name the group `{{ context.app_crate }}_app` as `appRole` of the tenant database in the platform
repository, then set the logins it creates in the HelmRelease. Without `backing.postgres.shared.migration` the
migrate Job uses the login of the processes, which then has to own the tables.

The migrations fail with `role {{ context.app_crate }}_app is missing` when the server has no such role. The compose database
gets it from `make db-up`, also on an old volume, and a dedicated cluster from `managed.roles`. Both can run again
at any time. A restored backup of the whole cluster brings its roles along. A `pg_dump` of one database does not,
so create the role before you restore one.

The owner is `app` on a dedicated cluster and the schema role of the tenant on shared Postgres. Neither is a superuser, and neither has `CREATEDB`, `REPLICATION` or `BYPASSRLS`. The local
compose stack and the generated tests migrate as an `app` role with the same rights and run the product as
`{{ context.app_crate }}_app`, so a migration that needs a superuser and a query that lacks a grant fail in `make test`
before they reach a cluster. The owner owns the database and its
`public` schema, so it can create tables, functions, policies and trusted extensions such as `pgcrypto`.
Untrusted extensions such as `timescaledb` belong in the Cluster's `postInitApplicationSQL`.

A migration that creates its own roles needs `CREATEROLE`. Set it in `baukit.toml`:

```toml
[postgres]
owner_create_role = true
```

The flag needs dedicated Postgres in every environment, because role names are global to a Postgres
cluster and the shared one is not the product's to fill; `baukit doctor` fails otherwise. With it,
`backing/postgres-dedicated/postgres.yaml` runs `ALTER ROLE app CREATEROLE` in `postInitApplicationSQL`, and
the local owner and test owner get `CREATEROLE` as well. CNPG runs that SQL only when it creates the cluster;
on an existing cluster, run it once as the superuser on the primary:

```sh
kubectl exec -n {{ context.app_name }}-testing {{ context.app_name }}-postgres-1 -c postgres -- \
  psql -U postgres -d app -c 'ALTER ROLE app CREATEROLE'
```

Don't list `app` under the Cluster's `managed.roles`, only `{{ context.app_crate }}_app`. CNPG then owns its memberships and revokes the ones
migrations grant it on the next reconcile. Since PostgreSQL 16 the owner holds only `ADMIN` on the roles it
creates, so migrations follow three rules:

- Create the roles in a migration. The owner can grant only roles it created, so a role made by
  `postInitApplicationSQL` or by hand cannot be granted, switched into or handed objects.
- Before `SET ROLE r` or `ALTER ... OWNER TO r`, give the owner membership: `GRANT r TO CURRENT_USER`, or
  `SET createrole_self_grant = 'set, inherit'` before the `CREATE ROLE` statements.
- Before handing objects in `public` to `r`, run `GRANT CREATE ON SCHEMA public TO r`. A superuser skips
  that check, the owner does not.

With TimescaleDB, don't hand a hypertable to a `NOLOGIN` role. Retention and other policies run as the owner of the
table, and TimescaleDB starts no job for a role that cannot log in. `ALTER TABLE ... OWNER TO` reports nothing, the
job fails later. `baukit check security` reports it when the migrations name the role and the table. If the table must
keep that owner, remove the policy as `app` and add its job again with
`add_job('_timescaledb_functions.policy_retention', ...)`, because a job belongs to the role that adds it. Look for
failed jobs after such a migration:

```sql
SELECT job_id, hypertable_name, last_run_status, total_failures
FROM timescaledb_information.job_stats
WHERE total_failures > 0;
```

Background jobs 1 and 3 are TimescaleDB's own built-in policies (telemetry and job history retention), not product jobs.
A login that calls `hypertable_size()` needs `USAGE` on the schema `_timescaledb_internal`, where TimescaleDB stores the
chunks. `PUBLIC` has it after `CREATE EXTENSION`. Don't revoke it from the app login: TimescaleDB looks up its own tables
in that schema at the first query of each session, so every query on any table then fails with
`permission denied for schema _timescaledb_internal` (tested with 2.32.3). A test that starts as `postgres` and switches
with `SET ROLE` misses this, so test with a real login.

Row level security covers the hypertable, not its chunks, and each new chunk copies the grants of the hypertable. A login
with `SELECT` on the hypertable can therefore read the rows of every tenant from a chunk that it names. To close that,
grant the app login nothing on the hypertable. Give it a view with `security_barrier` instead, owned by a `NOLOGIN` role
that has the rights on the hypertable, is not its owner and has no `BYPASSRLS`. The policies then still apply through the
view, also to writes. Check it as the app login with a `SELECT` on a chunk from `show_chunks()`, which must fail.

A continuous aggregate cannot have row level security, and it shows the rows of every tenant to a login with `SELECT` on
it. Give the app login a `security_barrier` view that filters by the tenant setting instead.

A new TimescaleDB image does not update the extension in a database that exists already. After the rollout, compare both
versions in every database that has it, `template1` included:

```sql
SELECT default_version, installed_version FROM pg_available_extensions WHERE name = 'timescaledb';
```

If they differ, run the update there as the superuser `postgres`, in a session of its own:

```sh
psql -X -U postgres -d app -c 'ALTER EXTENSION timescaledb UPDATE'
```

The owner `app` may not do it. The update must be the first command of its session, and `-X` keeps a `.psqlrc` from
running one before it. Connections that were open during the update fail once, so restart the API and the worker
afterwards.

## Secrets

`*.enc.yaml` files ship as plaintext placeholders. Put the tenant's age recipients into
`.sops.yaml`, fill in the values, and encrypt each file in place:

```sh
sops --config deploy/gitops/.sops.yaml --encrypt --in-place deploy/gitops/testing/runtime-secret.enc.yaml
```

`scripts/release.sh` and `scripts/promote.sh` refuse to run while any `*.enc.yaml` lacks sops
metadata. `scripts/promote.sh` also refuses while the production overlay, or a backing component its
`kustomization.yaml` lists, still holds `REPLACE_ME`. It names each file, line and key. Replace the
placeholders in a secret before you encrypt it, because the check cannot read encrypted values.

## Check the pinned images

`scripts/release.sh` and `scripts/promote.sh` run `scripts/check-release.sh` before they commit the
pins. It fails when the registry lacks a pinned digest, when a product image was built with another
Baukit version than the chart of the overlay, and when it cannot reach the registry. The scripts then
restore the old pins. Run it by hand with:

```sh
scripts/check-release.sh --overlay testing
```

When a tunnel publishes the registry on another port, set
`BAUKIT_REGISTRY_ADDRESS=registry.example.com=registry.example.com:8443`. All three scripts then look up
the digests at that address. The certificate has to fit it, so `localhost` is refused.
{% if context.platform %}
## Canary releases

The API ships through a Flagger Canary (`canary.enabled` in `base/helmrelease.yaml`). Flagger writes
the API HTTPRoute from `route` in each `environment.yaml`, so `base/edge.yaml` has no API route. A
new image gets a share of the traffic in steps and Flagger rolls it back when the error-budget burn,
the 5xx share or the p95 latency fails a check. `canary.analysis.stepWeights` sets the steps:
testing moves 25 then 50 percent before promotion, production 1, 5, 10, 25 and 50 percent. The
platform must run Flagger with its Gateway API provider and the Prometheus the checks query.
A check without requests to the canary fails. When the service has little traffic, set
`canary.traffic.enabled: true` next to `canary.enabled`: the chart then runs a loadtester that sends
requests to the canary pods during the analysis. Users reach the new image only after it answered a first
round of these requests with 2xx.
A kustomize patch on an API HTTPRoute matches nothing here, because Flagger writes `{{ context.app_name }}-api`
itself and resets edits to it. Add a path to `route.hosts[].paths` instead.
{% endif %}
## Releases

`.github/workflows/release.yml` runs `scripts/release.sh` on every push to `main` outside
`deploy/gitops/`. It builds the `api`, `migrate`{% if context.worker and context.web %}, `worker`{% elif context.worker %} and `worker`{% endif %}{% if context.web %} and `web`{% endif %} images, pushes
`{{ context.gitops.registry }}/{{ context.app_name }}-<process>:<sha12>`, signs each by digest with cosign,
attests a CycloneDX SBOM and an OpenVEX document of the accepted advisories onto each digest with
`cosign attest`, and commits the `<sha12>@sha256:<digest>` pins to `testing/release.yaml`.
{% if context.web %}The backend images are targets of `backend/Dockerfile`; the web image is `web/Dockerfile`. Both
build with the repository root as context.
{% endif %}{% if context.gitops.lab_registry %}With `lab_registry` set in `[gitops]`, the release then copies each image and its signature by digest with `cosign copy` to
`{{ context.gitops.lab_registry }}/{{ context.app_name }}-<process>:<sha12>`. The digest does not change, so
the pins and signatures hold in both registries. Both overlays pull from the lab registry, so they
ship no GHCR pull secret; give the lab cluster pull access to that registry outside this repository.
{% endif %}`.github/workflows/promote.yml` (manual) verifies those signatures with `deploy/cosign.pub` and
copies the pins to `production/release.yaml`. Run either locally with `--dry-run` to see the
commands without building, pushing or signing.

An existing product adds these files with `baukit generate gitops`, which writes only missing files.

Repository setup:

- GitHub environment `release`, limited to `main`, with secrets `COSIGN_PRIVATE_KEY`,
  `COSIGN_PASSWORD` and `GITOPS_DEPLOY_KEY`.
- GitHub environment `production` with a required reviewer and the secret `GITOPS_DEPLOY_KEY`.
- A deploy key with write access whose private half is `GITOPS_DEPLOY_KEY`, allowed to bypass the
  branch protection on `main`.
- `deploy/cosign.pub`, the public half of the cosign key.
{% if context.gitops.lab_registry %}- Repository variable `LAB_REGISTRY_USER` and secret `LAB_REGISTRY_TOKEN` in the `release`
  environment, a push credential for the lab registry.
{% endif %}- Optional repository variables `BAUKIT_RUNS_ON` and `BAUKIT_GATE_RUNS_ON`, each a JSON runner
  label array such as `["self-hosted","lab","x64"]`. Unset, jobs run on `ubuntu-latest`.
