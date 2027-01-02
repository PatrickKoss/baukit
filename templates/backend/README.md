# {{ context.app_name }}

Install the optional Baukit CLI from the matching release tag:

```sh
cargo install --git https://github.com/PatrickKoss/baukit --tag v{{ context.template_version }} --locked baukit-cli
```

{{ context.product_description }} generated with Baukit template {{ context.template_version }}.

The development database uses PostgreSQL 18.7 Alpine. Its named volume mounts
`/var/lib/postgresql`, and the image stores data at
`/var/lib/postgresql/18/docker`. Recreate this project's local volume when
switching PostgreSQL major versions. New clusters keep data checksums enabled
and use SCRAM password encryption.

`make migrate` connects as `app`, which owns the database and is not a
superuser, like the owner of a CNPG cluster. Every other process connects as
`{{ context.app_crate }}_app`, which reads and writes rows and cannot change a table.
`postgres/initdb/10-owner.sql` creates `app` when the volume is new; on a volume
without it, run `docker compose down -v` once. `make db-up` creates
`{{ context.app_crate }}_app` when it is missing, also on an old volume. `make migrate`
reads its URL from `MIGRATE_DATABASE_URL`. Migrations follow the rules in
`deploy/gitops/README.md` under "Migrations and roles".

## Run locally

The unauthenticated API uses the in-memory repository when `{{ context.app_env }}__DATABASE__URL` is absent. To use PostgreSQL, configure the standard database section and run migrations explicitly:

```sh
export {{ context.app_env }}__DATABASE__URL=postgres://{{ context.app_crate }}_app:app@localhost{% if context.port_offset > 0 %}:{{ context.postgres_host_port }}{% endif %}/{{ context.app_crate }}
make migrate
make run
```

Migrations are never run during API startup. The public API listens on port {{ context.api_host_port }} and private health, readiness, metrics, and build endpoints listen on port {{ context.ops_host_port }} by default.

`routes` in the API crate builds the product routes and `finalize_api` applies the Baukit HTTP layers. The API binary adds {% if context.auth_enabled %}authentication and rate limiting{% else %}any request middleware{% endif %} between the two, so every public response, including {% if context.auth_enabled %}401 and 429 rejections{% else %}middleware rejections{% endif %}, carries CORS headers, a request ID, and `Cache-Control: private, no-store`. Browsers can read `Retry-After` and the `RateLimit-*` headers. A handler that sets its own `Cache-Control` keeps it. `routes` also refuses a NUL character in the URL and in every `ApiJson` body with `400 validation_failed`. A router merged outside `routes` adds `baukit_http::refuse_nul()` itself, and one that checks a signature reads its raw body and needs no such layer. The operations listener does not use these layers. Setting `{{ context.app_env }}__OPS__ADMIN_TOKEN` adds `PUT /ops/log-level` to the operations listener, which raises the log filter for named targets until a TTL ends (default 300 s, at most 3600 s); the route has its own IP limit of 10 calls a minute and never exists on the API port. When `{{ context.app_env }}_SECRETS_DIR` names a directory, as in the deployed pods, the token comes from the file `{{ context.app_env }}__OPS__ADMIN_TOKEN` in it. The process reads the directory again every 10 seconds, so a changed token works without a restart and the old one stops working. Each `LiveSecret` field of the configuration reloads this way, including the database{% if context.auth_enabled %} and Redis logins and OAuth client secrets. Key rings still need a restart{% else %} login{% endif %}. An OpenMetrics scrape of `/metrics` carries `trace_id` exemplars on the duration histograms.

`backend/Dockerfile` has separate `api`, `migrate`{% if context.worker %}, and
`worker`{% endif %} runtime targets. Build each process from the backend context,
for example `sh scripts/docker.sh build --target api -t {{ context.app_name }}-api:local backend`.
Pass `--build-arg GIT_COMMIT=$(git rev-parse --short=12 HEAD)` to record the
source revision in `build_info`; omitted build args retain the `unknown` default.
For a checkout generated with `--baukit-path`, use the Baukit repository root as
the context and pass `BACKEND_CONTEXT`, `BAUKIT_CONTEXT`, and the generated
absolute Cargo path as `BAUKIT_DESTINATION`; this keeps local path dependencies
inside the Docker build context without editing generated source.
{% if context.worker %}
`make run-worker` starts the durable worker, which requires PostgreSQL and exposes only the private operations listener. Its `[worker]` product configuration is available through `{{ context.app_env }}__WORKER__CONCURRENCY`, `{{ context.app_env }}__WORKER__JOB_TIMEOUT_SECONDS`, `{{ context.app_env }}__WORKER__POLL_INTERVAL_MILLISECONDS` and `{{ context.app_env }}__WORKER__ADMIN_TOKEN`. The lease keeps the 60 s `baukit-jobs` default because the worker heartbeats its leases, so a job may run longer than one lease. The worker pool sets `statement_timeout` to the job timeout. Setting the admin token adds `POST /admin/jobs/requeue` to the private operations listener, which returns failed jobs of the handled types to pending; the route never exists on the API port. Creating an item through the PostgreSQL adapter atomically emits the demo `item.created` outbox job. The generated handler logs identifiers only, and the ignored Docker integration test proves the real claim, handle, and completion path.
{% endif %}
{% if context.auth_enabled %}Read [authentication provider setup](docs/auth-providers.md) before running this product.

{% endif %}{% if context.auth_oidc %}
Every generated API route requires a bearer token. `GET /me` also maps the token's stable `sub` claim to an internal user UUID. Auth configuration follows the product convention `{{ context.app_env }}__AUTH__ISSUER` and `{{ context.app_env }}__AUTH__AUDIENCE`, defaulting to the composed realm and `{{ context.app_name }}-backend` audience.

`make dev` starts Keycloak and Redis, validates the declared development policy, and reconciles the retained Keycloak volume. Run `make db-up` separately when the API needs PostgreSQL. The API's rate limiter connects to Redis at startup in every environment and exits with `RateLimitStoreError` when it cannot, so run `make dev` before `make run`. Compose publishes Redis on `127.0.0.1:{{ context.redis_host_port }}`{% if context.port_offset > 0 %} and `make run` passes that address as `{{ context.app_env }}__RATE_LIMIT__REDIS_URL`{% else %}, which matches the `{{ context.app_env }}__RATE_LIMIT__REDIS_URL` default of `redis://127.0.0.1/`{% endif %}. Deployments set that variable to their own Redis. Sign in as `test` / `development-password`; the imported realm contains the confidential backend client{% if context.web %}, a PKCE-only web client{% endif %}{% if context.mobile %}, and a PKCE-only mobile client{% endif %}. The checked-in credentials are development-only. Existing generated realms used the shorter `password` credential. The reconciler leaves that existing password unchanged unless you request a reset.

The development realm selects the unbranded `baukit-accessible` login theme. Compose mounts `keycloak/themes` read-only at `/opt/keycloak/themes`. The theme inherits `keycloak.v2` and adds two scripts and a few texts. It does not copy Keycloak FreeMarker templates. The first script adds required-field semantics, linked live errors, and deliberate error focus to the inherited login and registration forms. It moves the focus to an error from the server only while nobody has moved it or typed. Its own messages use the PatternFly classes of Keycloak's errors, so they get the same color. `kcMarginTopClass` in `theme.properties` keeps a gap above "Try another way" and "Sign in with Passkey" on phones, where Keycloak has none. A second script reads the app's appearance from the OAuth `state`. When the state looks like `ap1.<d|l|s>[.<PRIMARY>.<SECONDARY>].<nonce>`, the page keeps the requested light or dark mode even if the operating system prefers the other one, and it sets `--baukit-auth-primary`, `--baukit-auth-secondary`, and `--baukit-auth-on-primary` on the root element. The base theme does not paint with those colors, but a product child's CSS can. `@baukit/auth-native` and `@baukit/auth-web` build that state with `appearanceStateDecoration`. Any other state leaves the page on its defaults. {% if context.open_registration %}Registration is open, because `baukit.toml` sets `open_registration = true` under `[auth]`. To close it, delete that line, set `registrationAllowed` to `false` in `keycloak/realm.json` and `SIGN_IN.openRegistration` to `false` in the `product.ts` of each app, then run `make dev` to reconcile the retained realm.{% else %}Registration remains disabled by default. When the product needs self-registration, set `open_registration = true` under `[auth]` in `baukit.toml`, `registrationAllowed` to `true` in `keycloak/realm.json` and `SIGN_IN.openRegistration` to `true` in the `product.ts` of each app, then run `make dev` to reconcile the retained realm.{% endif %}

Products can select `baukit-accessible` directly or add a product theme under `keycloak/themes/PRODUCT/login` with `parent=baukit-accessible`. Put product CSS in `resources/css`, translated message overrides in `messages`, and list the CSS in the child `theme.properties`. A child that adds its own `scripts` property must also list `js/accessibility.js` and `js/theme-preferences.js`, which Keycloak resolves through the parent. The generated `baukit-accessible-test` child is a neutral fixture that proves CSS, message, script, and parent lookup. Do not use that fixture as a product theme.

`messages/messages_de.properties` of `baukit-accessible` replaces the German texts in which Keycloak says "Sie" with texts that say "du", like the texts of the apps. `messages_en.properties` holds the name of the language menu, which Keycloak 26.8.4 lacks. `email/messages/messages_de.properties` does the same for the e-mails that Keycloak sends, and `emailTheme` in `keycloak/realm.json` selects it. It stays `baukit-accessible` when `login_theme` in `baukit.toml` names your own theme. The German pages and e-mails appear once the realm sets `internationalizationEnabled`, `supportedLocales` and `defaultLocale`, which the generated realm does not. If your product says "Sie", put Keycloak's own texts back in the `messages_de.properties` of your child theme and set `emailTheme` in `keycloak/realm.json` to `keycloak`. A new Keycloak version can add formal texts. The browser matrix reads all German texts of the pages and the e-mails from the running Keycloak and fails with the key and the text, so add an informal text for each. Don't use `localizationTexts` of the realm for this, because they replace the text in every theme.

Five rules for the CSS of a product theme:

- Leave at least 7 px between a field and the message below it (`.pf-v5-c-form__helper-text`). Keycloak leaves 4 px, and a ring of 3 px with an `outline-offset` of 3 px then cuts through the text.
- If your theme draws its own focus ring outside the fields, for example with an `outline-offset` of 3 px on `.pf-v5-c-form-control:focus-within`, also add `.pf-v5-c-form-control:focus-within { z-index: 1; }`. The "Show" button beside a password field is positioned and comes later, so it otherwise covers the right edge of the ring.
- If your theme draws the ring around the field, take the browser's ring off the input with `outline: 3px solid transparent` on `.pf-v5-c-form-control > :is(input, select, textarea):focus-visible`. `outline-color: transparent` is not enough, because the outline style stays `auto` and Chrome still draws a white or dark line beside your ring. `outline: none` leaves no ring in forced colors when your own ring is a `box-shadow`. The browser matrix checks every control of the sign-in and registration pages in light, dark and forced colors.
- Give a button with a `min-height` also `display: flex`, `align-items: center` and `justify-content: center`. "Try another way" is a link with the classes of a button, and its text otherwise stays at the top.
- To change the gap above "Try another way", set `kcMarginTopClass` in the child `theme.properties`. The PatternFly class sets it with `!important`.

An open registration form stays open when the person signs in in another tab. Keycloak's `authChecker.js` would leave the form, and the request that follows deletes the session cookies, so the other tab could not sign in. `accessibility.js` stops that check on the registration page. A theme that copies this one needs the script too.

The appearance hint in detail: the nonce in `ap1.<d|l|s>[.<PRIMARY>.<SECONDARY>].<nonce>` is at least 64 lowercase hex characters, and the colors are six-digit hex values. `js/theme-preferences.js` reads `state` from the authorization URL, or `st` from the base64url `client_data` parameter that Keycloak adds after a form post. For `d` or `l` it sets `data-baukit-theme` on the root element and pins the `pf-v5-theme-dark` class. `keycloak.v2` toggles that class from `prefers-color-scheme` in its own module script, so the script watches the class list and restores the requested mode. For `s` it leaves Keycloak's handling alone. `--baukit-auth-on-primary` is black or white, whichever contrasts more with the primary color. The contrast is at least 4.5:1 on every color. The hint carries no user data. The provider and its access logs see the whole state, so do not add anything else to it.

Restart Keycloak after editing a mounted theme so cached resources and theme properties cannot hide a change. Keycloak runs only on developer machines and in E2E, so the theme has no production packaging.

The compatibility contract covers Keycloak `26.7.5` and `26.8.4`. The browser matrix needs Docker Compose 2.24.4 or later and uses disposable containers on Docker-assigned loopback ports. It depends on `#kc-form-login`, `#kc-register-form`, standard control IDs, `input-error-{name}`, and the PatternFly 5 or 6 required-marker and form-group classes inherited from `keycloak.v2`. Before changing the Keycloak patch or minor version, inspect those contracts and rerun the browser matrix. The browser test reads the required registration fields from the realm's user profile and the redirect address from the client `{{ context.app_name }}-web`. Run the fake-DOM gate with `make keycloak-theme-test`. Run the browser matrix with `make keycloak-theme-browser-test`.{% if context.quality_strict and context.auth_oidc %} The gate runs it as the step `keycloak-browser`.{% endif %}

Chromium and WebKit, the engine of Safari, run one after the other in the Playwright image that `scripts/playwright-pins.txt` pins, inside the network of its Keycloak, so the machine needs no browser. The first run downloads the matching `playwright-core` package into `.tools/` and checks its SHA-256. The suite signs in as the first user with a lasting password in `keycloak/realm.json`. Set `KEYCLOAK_TEST_USERNAME` and `KEYCLOAK_TEST_PASSWORD` to use another one.

Put checks of your own into `scripts/keycloak-theme.local.browser.mjs`. The runner starts it after the checks of the template with the same `KEYCLOAK_*` variables. To open both browsers, import `ENGINES` from `scripts/keycloak-theme-engines.mjs`. Print a line that starts with `PASS` for each check, and exit with a status other than 0 when one fails. The template never writes that file, so an update leaves it alone.

For an existing generated product, regenerate or copy the `keycloak/themes` tree, add the read-only Compose mount, add `loginTheme` and `emailTheme` to `keycloak/realm.json` and `keycloak/reconcile.json`, then run `make dev`. A product with an existing copied theme can instead change its parent to `baukit-accessible`, keep only product CSS and messages, and delete copied upstream templates after this browser matrix passes.

`keycloak/realm-policy.json` declares the environment class and the accepted password, TLS, brute-force, PKCE, direct-grant, and redirect bounds. Run `make keycloak-policy` after editing the realm. `keycloak/reconcile.json` selects the realm fields, public clients, users, origins, and redirects that `make keycloak-reconcile` may repair. The reconciler merges active URLs and leaves unselected live fields intact. It creates a missing selected user with the checked-in development credential, but it does not reset an existing password unless you pass `--reset-password USERNAME` to `scripts/reconcile_keycloak.py`.

If the configured development administrator no longer authenticates, the reconciler creates a random temporary recovery administrator while Keycloak is stopped, repairs the configured administrator, and removes the temporary account. It also attempts that cleanup when reconciliation is interrupted or fails. The script does not print administrator passwords, user credentials, access tokens, or Keycloak response bodies.

`compose.yaml` pins Keycloak's development issuer to `http://localhost:{{ context.keycloak_host_port }}/realms/{{ context.app_name }}` with `KC_HOSTNAME`. Discovery through `127.0.0.1` advertises `localhost` too. Use `localhost` for the backend issuer, the browser and mobile configuration and discovery, because token validation compares the issuer as text. Without `KC_HOSTNAME`, Keycloak names whichever host the caller used, and the backend refuses a token requested through `127.0.0.1`. `localhost` also matters in the browser: Keycloak may mark its login cookie `Secure`, and browsers give `localhost` special secure-context treatment that is not portable to arbitrary HTTP hostnames. The generated headless helper accepts that cookie over local HTTP solely for disposable development; production issuers must use HTTPS.

{% if context.web or context.mobile %}After the API is running, exercise discovery, PKCE, and authenticated `/me` without a client secret:

```sh
python3 scripts/pkce-login.py \
  --issuer http://localhost:{{ context.keycloak_host_port }}/realms/{{ context.app_name }} \
  --client-id {{ context.app_name }}-{% if context.web %}web{% elif context.mobile %}mobile{% else %}backend{% endif %}
```

{% if context.mobile %}For the mobile client, also pass `--redirect-uri {{ context.app_name }}://{{ context.mobile_redirect_path }}`. {% endif %}The helper's client ID is always explicit so product smoke tests cannot silently use another product's client.
{% else %}This realm has no public PKCE client. Add a product-owned public client before using `scripts/pkce-login.py`; its `--client-id` argument is mandatory so smoke tests cannot silently use another product's client.
{% endif %}
The ignored `local_realm` test imports `keycloak/realm.json` into a disposable Keycloak and deletes the `test` user through the backend's service account. Run it after a Keycloak upgrade or a realm change.
{% endif %}{% if context.auth_clerk or context.auth_workos %}
Every generated API route requires a bearer token. Production verifies {{ "Clerk session tokens" if context.auth_clerk else "WorkOS AuthKit access tokens" }}. Locally, `make dev` starts Keycloak and Redis and reconciles a realm whose clients issue tokens with the same claim names, and `config/local.toml` points the same {{ "`ClerkVerifier`" if context.auth_clerk else "`WorkOsVerifier`" }} at that realm's issuer and JWKS. [Authentication provider setup](docs/auth-providers.md#local-development) lists the mappers. Sign in as `test` / `development-password` through the `{{ context.app_name }}-local` PKCE client:

```sh
python3 scripts/pkce-login.py \
  --issuer http://localhost:{{ context.keycloak_host_port }}/realms/{{ context.app_name }} \
  --client-id {{ context.app_name }}-local \
  --redirect-uri http://127.0.0.1:{{ context.local_callback_port }}/callback --scope openid
```

The ignored `local_realm` test starts the same realm in a disposable Keycloak and checks that its token passes this product's verifier and fails the other provider's.
{% endif %}
Useful commands:

```sh
make setup
make preflight
make check
{% if context.auth_enabled %}make keycloak-policy
make dev
{% endif %}make openapi
baukit doctor
make openapi-client
```

`make setup` creates `web/.env` and `mobile/.env` when those capabilities exist. Later runs append assignments that were added to the matching `.env.example`, in example-file order, without replacing local values, comments, whitespace, or line endings. The script prints added key names but never their values. Any existing assignment wins, including `export`, blank, and quoted assignments. For duplicate example keys, the first assignment is used. For duplicate local keys, the file is left unchanged.

`make preflight` fails before dependency resolution when the generated product
needs a private Git dependency but its SSH agent is missing, unusable, or has no
loaded identity. Set `BAUKIT_PREBUILT_IMAGES=true` only when the required images
already exist and no build will fetch private dependencies. If the web product
adds Playwright, the same script checks, installs, and runs a supplied command
with browsers under `~/.cache/ms-playwright`, where Playwright on Linux and the
strict gate look too (for example,
`sh scripts/preflight.sh -- corepack pnpm --dir web exec playwright test`).
`PLAYWRIGHT_BROWSERS_PATH` selects another directory. The scripts read a relative
path from the repository root.

`.github/workflows/ci.yml` runs every generated backend{% if context.web %}, web{% endif %}{% if context.mobile %}, and mobile{% endif %} gate, including ignored Docker-backed Rust tests. `deploy/values.yaml` is the product-owned input for the shared `baukit-app` Helm chart. Matching backend workflow notes are installed for both Codex and Claude discovery paths.

`make openapi` refreshes the committed backend schema. `make openapi-client` consumes that schema without rebuilding the backend or requiring `baukit` on `PATH`; it uses current Node.js LTS with corepack or npx and writes `generated/openapi.d.ts`.

Handlers document only the statuses they return themselves. `error_response_rules()` in `{{ context.app_name }}-api` documents the rest from the middleware: 400, 413, 415, and 422 on operations with a JSON body, 400 and 404 on operations with a path parameter,{% if context.auth_enabled %} 401 on secured operations, 429 on every operation,{% endif %} and 500 and 504 on every operation. It also adds `X-Request-Id` to every response{% if context.auth_enabled %}, `Retry-After` to 429, and `WWW-Authenticate` to 401{% endif %}. Add a rule there when middleware starts returning a new status, then run `make openapi` and `make openapi-client`.

## Backend layout

- `{{ context.app_name }}-domain`: business types and invariants; no framework dependencies.
- `{{ context.app_name }}-ports`: repository traits and boundary errors.
- `{{ context.app_name }}-services`: use cases that depend only on ports.
- `{{ context.app_name }}-api`: Axum routes, DTOs, error mapping, and Utoipa schema.
- `{{ context.app_name }}-postgres`: one SQLx adapter per aggregate (`PostgresItemRepository`, `PostgresUserRepository`, and future peers), all allowed to share a pool without growing one catch-all repository.
{% if context.worker %}- `{{ context.app_name }}-worker`: static job contracts and handlers executed by `baukit-jobs::WorkerRunner`; the PostgreSQL item transaction writes the durable outbox row.
{% endif %}
- `{{ context.app_name }}-bin`: API composition plus `migrate` and `openapi` binaries; its API composition includes the in-memory adapter.
- `backend/tests`: Baukit conformance, OpenAPI drift, and ignored Docker-backed PostgreSQL tests.

The workspace consumes Baukit from {{ context.baukit_dependency_description }}. Generated applications build and run directly with Cargo and do not need the Baukit CLI.

The product-root `limits.json` contains example resource limits. The domain `limits` module embeds and validates it, and web and mobile load the same file. Read [resource budgets](https://github.com/PatrickKoss/baukit/blob/v{{ context.template_version }}/docs/guide/resource-budgets.md) in baukit's guide before replacing the values.

By default, `baukit new` resolves and emits Cargo and pnpm lockfiles at scaffold time. Keep them committed, update them with `make lockfiles` after dependency changes, and use `--locked` / `--frozen-lockfile` in automation. Offline generation can use `--skip-lockfiles`, but `sh scripts/lockfiles.sh` must run before the first build.

## Repository setup

Generation never commits or pushes on your behalf. For a new directory:

```sh
git init
git add .
git commit -m "Scaffold {{ context.app_name }} with Baukit"
git remote add origin git@github.com:YOUR_ORG/{{ context.app_name }}.git
git push -u origin main
```

For an existing or orphan-branch repository root, run `baukit new {{ context.app_name }} ... --dir . --into-existing`; existing differing files are reported as conflicts and never overwritten.

Existing generated products can adopt append-only environment setup by copying `scripts/setup.sh`, `scripts/reconcile-env.py`, and its test from the current template, then replacing instructions that copy `.env.example` over `.env` with `make setup`. Existing `.env` bytes remain unchanged. The script only appends missing assignments.
{% if context.auth_enabled %}

## Profile and identity deletion

The authenticated API requires PostgreSQL. `DELETE /me` requires a stable
`Idempotency-Key` with 16 to 128 visible ASCII characters. It removes the
`user_identities` row, fences the subject, and queues identity deletion in one
transaction.
`PostgresProfileErasure` deletes the items, browser sessions, API tokens, client grants and consents of
the subject. Add every product-owned table and job to it when adopting this template. Keep its lock
order, which is the order of the writes, or an erasure and a write can deadlock.
{% if context.worker %}The durable worker runs every purge in `backend/crates/{{ context.app_name }}-bin/src/maintenance.rs` daily.{% else %}The chart's `maintenance` CronJob runs every purge in
`backend/crates/{{ context.app_name }}-bin/src/maintenance.rs` daily.{% endif %} Track external data in the deletion inventory.

A completed inline provider deletion returns 200. An unavailable provider
returns 202 with an operation ID and Location for
`GET /me/erasures/{operationId}`. A supervised in-process identity worker runs
in the API for every provider. The optional standalone worker handles only
item-created demo jobs. The identity runner claims only `identity.account.delete`
jobs, so the runners do not claim each other's work. Keep the API deployed while
identity erasures remain pending.
It keeps retrying pending identity jobs with backoff. Alert on failed operations
and repair their retained jobs before resetting status to pending and attempts
to zero. Exclude failed identity jobs from general retention cleanup.

Ordinary requests from fenced subjects return 401 `profile_erased`. Status
lookup and DELETE replay remain available to the original token's subject.
Subject resolution checks the fence in the profile-insert transaction.
Item writes outside `account_layers` fail with `RepositoryError::NoWriteFence`
(500); tests that write without a request open a scope with
`sessions::system_writes`. Integration tests share one port set (`TestPorts` in
`backend/tests/support/ports.rs`), and
`{{ context.app_crate }}_bin::product_credential_stores` returns the stores
behind `product_credentials`.

Configure the deletion API credential and the root key of the data keys as described
in [authentication provider setup](docs/auth-providers.md). The selected provider's
adapter deletes the identity after the product transaction commits. A provider
404 completes deletion; 5xx and 429 responses use the durable retry worker.

Run the Docker endpoint conformance test with
`cargo test --manifest-path backend/Cargo.toml --test integration identity_erasure_conformance -- --include-ignored`.
`backend/tests/profile_erasure.rs` checks which rows an erasure deletes, on the memory
erasure store without Docker and on PostgreSQL with `--include-ignored`. Add each table that
`PostgresProfileErasure` deletes to its `seed` and `rows`.
See the Baukit product-profile erasure contract for analytics deletion and
migration of existing product receipts.
{% endif -%}
{% if context.platform %}
## Platform receiver

Run `make setup` to copy the backend runtime settings into `.env`, start
PostgreSQL with `make db-up`, then run `make migrate` and `make run`. The product
starts in standalone mode with free entitlements. Follow [platform setup](docs/platform.md)
to configure a hub, implement the product event port and schedule receipt cleanup.
{% endif %}