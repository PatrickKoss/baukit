# Baukit CLI

Install the CLI from the release tag:

```sh
cargo install --git https://github.com/PatrickKoss/baukit --tag v0.53.0 --locked baukit-cli
baukit --version
```

The CLI is not published to crates.io. Use the tag that matches the product's
`template_version` so its embedded templates and dependency versions agree.

`baukit new NAME ...` creates a new `NAME/` directory. To scaffold an existing
or orphan-branch repository root without overwriting differing files, use
`--dir . --into-existing`. Generation deliberately does not commit or push:

```sh
git add .
git commit -m "Scaffold product with Baukit"
git remote add origin git@github.com:YOUR_ORG/NAME.git
git push -u origin main
```

Use `--pwa` with `--mobile` or `--web` to generate the service worker build.
The web app hosts it when both apps are present. Otherwise Expo web hosts it.
Run `corepack pnpm run build:sw` before exporting the Expo web app, then
`corepack pnpm run build:sw:check` to check the worker artifact.

Use `--auth oidc`, `--auth clerk` or `--auth workos` with any backend, web or
mobile flavor. Each also supports `--backend --mcp`. Every `--auth` flavor includes the
development Keycloak realm in `keycloak/realm.json`. Managed providers use their official web SDKs;
mobile uses Clerk Expo or WorkOS AuthKit public-client PKCE. Generated READMEs
describe client IDs, publishable keys and backend secret bindings.
The generated backend's `docs/auth-providers.md` explains external OIDC issuers.
See the [MCP guide](../docs/guide/mcp.md) for each provider's OAuth client setup
and token binding.

Use `--port-offset N` when several generated products run on one development
machine. The CLI adds `N` to each generated PostgreSQL, API, operations,
Keycloak, Redis, and fake-provider host port, then records the offset in `baukit.toml`.
An offset of zero keeps the default ports and is omitted from the manifest.
`baukit doctor` checks the generated port references against the recorded
offset.

`openapi.consumers` lists generated TypeScript declarations. Raw schema copies
remain product-owned until a second product needs them. The
[raw OpenAPI mirror decision](../docs/adr/0031-openapi-mirrors.md) records the
proposed manifest and strict-check behavior.

Each frontend can have its own `pnpm-workspace.yaml`. A product can instead
use one root workspace whose `packages` patterns include every enabled app
(`mobile` and `web`). Doctor checks inclusions and exclusions in those
patterns.

`capabilities.analytics` selects the mobile analytics adapter. It accepts
`"posthog"` or `"none"`. Generated manifests select `"posthog"`; older
manifests without this setting do not select an adapter. Set it to `"none"`
when the product does not collect analytics. Doctor requires
`@baukit/analytics-posthog-native`
only for `"posthog"`. With `"none"`, it requires neither analytics files nor
`@baukit/analytics-core`. The web template uses `NoopTransport` and has no required
PostHog adapter. Auth adapters follow `capabilities.auth`; the Expo SQLite
adapter remains required by the generated mobile record store.

Products with independently assigned ports can override the offset in
`baukit.toml`. Host ports apply to local URLs and `make dev`; container ports
apply to Compose targets and deployment values. For example:

```toml
[ports]
api = { host = 17001, container = 8080, service = "backend" }
ops = { host = 17002, container = 9090, service = "backend" }
postgres = { host = 17003, container = 5432 }
keycloak = { host = 17004, container = 8080 }
web = { host = 5673 }
web_preview = { host = 4773 }
metro = { host = 8093 }
web_extra = [8082, 19006]
```

The other supported names are `redis` and `fake_provider`. `service` overrides
the Compose service name. Undeclared ports retain their offset defaults.
PostgreSQL, Keycloak, and Redis must keep container ports 5432, 8080, and 6379
for the generated images. Doctor checks literal Compose mappings and parameter
defaults against declarations, and checks loopback source URLs against host
ports. Runtime environment overrides remain product-owned.

`web`, `web_preview`, and `metro` accept only `host`. They have no container
port or Compose service. They are independent of `port_offset`. Without a
declaration, Vite dev uses 5173, preview uses 4173, and Expo chooses its own
Metro port. Doctor skips undeclared dev ports. Declared hosts must differ from
all other declared hosts and the effective service ports, including Keycloak
on 8081 plus the offset.

`web_extra` lists host ports for other browser clients. It requires `web`, must
not be empty, and cannot contain duplicates or collide with another effective
host port. Templates do not render it. When `web` is declared, doctor accepts
loopback Keycloak origins and redirects and backend `authorized_parties` on
`web`, declared `web_preview` and `metro` ports, and every `web_extra` port.
Vite's dev port, the stack Playwright default, and the PKCE redirect default
must still use `web`.

When `baukit new --force` or `baukit new --into-existing` finds `baukit.toml`
in the destination, it renders with that manifest's ports and keeps the manifest
unchanged. Existing files remain untouched and differences appear in
`baukit-conflicts.txt`. Render into an empty directory with a copy of the
manifest to review and copy the changed files. There is no `upgrade` command.
See [dev ports](../docs/dev-ports.md) for the checks and re-rendering steps.

Doctor checks identity where code consumes it. Analytics context names must match `app.name`. It follows local constants and relative
named imports, including renamed bindings. Expo's slug can use a product's
public name. Backend config consumers must agree on one namespace; authenticated
backends use `app.name`. An unauthenticated backend can use a different config
namespace, which its analytics context can also use. For example, a product
can use `sl` for packages and `quest` for config and analytics.

A product needs a consumed identity source. Doctor accepts inline Expo config
and backend `ConfigLoader::new` calls. It does not require
`src/product.ts` or a library constant named `PRODUCT`. Missing imported bindings,
empty identities, and conflicting backend namespaces still fail. These static
checks cover literal names and constants; compilation checks computed values.

Doctor does not require the template's guidance filenames. Products can write
API policy, fake-provider, sync-table, navigation, observability, budget, and
local-data-retention guidance under their own names. Generated links should
be updated when a document moves. Doctor checks the declared OpenAPI schema and
consumers. For MCP, it checks the Rust router, OAuth configuration, metadata
route, scoped tool registration and schema drift test.

## Backend image settings

Baukit owns the backend Dockerfile. `baukit new` renders it, and existing
products regenerate it after changing image settings or updating Baukit:

```sh
baukit generate dockerfile
baukit generate dockerfile --check
git diff -- backend/Dockerfile
```

`--check` leaves the file alone and exits nonzero when it is missing or stale.
Doctor keeps its missing-file check and reports
`backend Dockerfile <path> differs from the render; run baukit generate dockerfile`
when the committed bytes differ. Both commands use `doctor.backend_dockerfile`
and otherwise write beside `doctor.backend_manifest`.

The optional `[backend.image]` section keeps `schema_version = 1`. Omitting it
builds `api` and `migrate` from `<app.name>-bin`, plus `worker` when
`capabilities.worker` is true. Each binary has a separate distroless stage
and `/app/<binary>` entrypoint. The migrate stage also contains migrations and
the bin crate's Cargo manifest at their compile-time paths.

`CARGO_TARGET_CACHE_PREFIX` selects the Cargo target cache for each builder stage.
The generated `scripts/docker.sh` uses `<app>-<hash>`, where `<hash>` is the
first 12 hexadecimal digits of the SHA-256 of the checkout's absolute physical
path. It uses `sha256sum` on Linux and `shasum -a 256` on macOS. The strict
quality gate uses this script for image builds. Use it to isolate builds by
checkout:

```sh
sh scripts/docker.sh compose --profile backend build
sh scripts/docker.sh build --target api -f backend/Dockerfile \
  --build-arg BACKEND_CONTEXT=backend .
sh scripts/docker.sh buildx build --target api -f backend/Dockerfile \
  --build-arg BACKEND_CONTEXT=backend .
```

Set `CARGO_TARGET_CACHE_PREFIX` in the environment to override the computed
value. The wrapper passes it as a build arg for `build` and `buildx build`,
and exports it for Compose. Compose and the Dockerfile default to `app.name`
when the prefix is unset. Plain Compose builds share the app-wide target cache
across checkouts, as before. The Cargo registry cache stays shared. Separate
checkout prefixes prevent Cargo from reusing stale artifacts when BuildKit
preserves source mtimes.

Existing products must copy `scripts/docker.sh`, update their Compose build args
and route image builds through the script. Regenerating only the Dockerfile
does not update these callers.

| Setting | Default and meaning |
| --- | --- |
| `binaries` | Capability defaults above. An explicit list replaces them. Every binary gets its own stage. |
| `bin_crate` | `<app.name>-bin`. Override for a product whose Cargo package has another name. |
| `backend_context` | `"."`. Default for the `BACKEND_CONTEXT` build arg. Use `"backend"` for a repository-root context. |
| `cargo_build_jobs` | Unset. Optional positive default for `ARG CARGO_BUILD_JOBS`; Cargo chooses its own limit when absent. |
| `apt_packages` | Empty list. Builder packages installed with `--no-install-recommends`. |
| `runtime_packages` | Empty list of `{ stage, packages }`. Selected stages use Debian slim and install `ca-certificates` plus these packages with `--no-install-recommends`. An empty package list selects slim with only `ca-certificates`. They run as `65532:65532`; other stages stay distroless. |
| `variants` | Empty list of `{ name, features, runtime_packages }`. Each variant builds all binaries with these Cargo features in `builder-<name>` and adds `<binary>-<name>` runtime stages. Variant `runtime_packages` defaults to an empty list. |
| `build_inputs` | Empty list of `{ source, destination }` copies into the builder. Sources are relative to the Docker build context; destinations are absolute. |
| `pre_build` | Empty list of `{ command, outputs }`. `command` is an argv array, run before Cargo in the same cache mount. `outputs` defaults to an empty list. |
| `runtime_files` | Empty list of `{ stage, source, destination }` copies from the builder. Relative sources resolve under `/workspace`; destinations are absolute. |
| `runtime_binaries` | Empty list of `{ stage, binary }` companion binaries copied to `/app/<binary>`. Both names must be declared binaries. |
| `writable_directories` | Empty list of `{ stage, path }` absolute directories owned by `65532:65532`, the distroless nonroot user and group. |
| `downloads` | Empty list of `{ stage, url, archive_sha256, binary, binary_sha256, destination }`. Downloads are tar.gz archives; `binary` is the relative archive member. |

Unknown fields fail parsing. Paths use letters, digits, `/`, `.`, `_` and `-`,
without `..`. Build-context sources cannot be absolute. Runtime sources outside
`/workspace` must be a declared pre-build output or its child. Runtime stage
names must appear in the binary list. Download URLs require HTTPS; both
checksums require 64 hexadecimal SHA-256 digits. Downloads use `ADD --checksum`,
verify the extracted binary, and copy it as root with mode `0555`.

`runtime_packages` requires a declared stage. Stage entries cannot repeat.
An empty `packages` list selects Debian slim with only `ca-certificates`.
Package names use the same rules as `apt_packages`: they start with a letter or
digit and contain only letters, digits, `.`, `+` or `-`.

Variant names match `[a-z][a-z0-9-]*` and cannot repeat. Generated stage names
must not collide with binaries, `builder`, or another variant's stages.
Each variant needs at least one feature. Features cannot repeat and use
letters, digits, `_`, `-`, `+`, `.` or `/`, including `dep/feature` syntax.
Variant package entries follow the same rules as base package entries.

```toml
[[backend.image.runtime_packages]]
stage = "worker"
packages = ["git"]

[[backend.image.variants]]
name = "smoke"
features = ["stack-fixtures"]
runtime_packages = [{ stage = "api", packages = ["socat"] }, { stage = "worker", packages = ["socat"] }]
```

Declare `stack-fixtures` in the bin crate's Cargo manifest before building this
example. `builder-smoke` builds all binaries with `--features stack-fixtures`.
Its target cache is `<app.name>-target-smoke`; the release builder keeps
`<app.name>-target`. Both share the Cargo registry cache. Each builder runs the
same pre-build commands and copies all binaries into `/out/` once.

The base runtime stages come first, so `--target api` keeps the release build.
Use `--target api-smoke` or `--target worker-smoke` to select a variant. Variant
stages keep runtime files, companion binaries, writable directories, downloads,
and migrate paths. Their packages are the union of the base and variant lists.
A stage uses Debian slim when either list has an entry, even an empty one.
Other stages keep distroless. In this example, `api-smoke` has `socat`, and
`worker-smoke` has both `git` and `socat`.

Pre-build arguments are shell-quoted literals. To run shell syntax, explicitly
use `["sh", "-c", "..."]`. Pre-build outputs needed at runtime must live outside
`target/`, which is a cache mount and does not become part of the builder image.
Use `runtime_binaries` to copy another built command.

The Dockerfile always sets `SQLX_OFFLINE=true`. Generated backends commit `.sqlx`
metadata, so image builds do not need a database. Refresh that metadata when
queries change. Runtime bind addresses, ports, and log settings belong in Helm
or Compose. The image does not declare `EXPOSE` or use cargo-chef.

The Rust, distroless and Debian slim defaults are pinned `tag@sha256` values
supplied by Baukit. They are not manifest settings. `RUST_IMAGE`, `RUNTIME_IMAGE`
and `PACKAGES_RUNTIME_IMAGE` build args can override them. The Dockerfile
declares `PACKAGES_RUNTIME_IMAGE` only when a base or variant stage selects
Debian slim.
`BACKEND_CONTEXT`, `BAUKIT_CONTEXT`,
`BAUKIT_DESTINATION`, `LIMITS_FILE` and `GIT_COMMIT` remain available, including
for builds of local-path fixtures from the Baukit repository root.

See the [`[backend.image]` reference](../docs/guide/manifest.md#backendimage)
for every key and its validation.

## Doctor paths for existing products

Doctor reads the Cargo workspace declared by the product. It scans those crates
for limits, worker and authentication wiring, including their declared test
and binary targets. Crate names do not need to match `app.name`. Mobile auth
checks use source symbols, so files can move or have product-owned names.
Doctor does not require a Keycloak guidance filename.

The Baukit registry pin census skips paths with a `fixtures` or `testdata`
component relative to the product root. Malformed manifests elsewhere still
fail doctor with their file path. Other layout checks keep their existing scope.

Paths below are optional and relative to the product root. They cannot contain
`..`. `backend_manifest` defaults to `backend/Cargo.toml`; `migrations` defaults
to `backend/migrations`. Dockerfile and .dockerignore default to the backend
manifest directory. Keycloak inputs and tools are discovered by their
content. Doctor reports ambiguous inputs instead of choosing one.

Use `waive` when a product covers an expected-file check another way. Each
entry has only `path` and `reason`. The reason should name where the product
covers the check, such as a shared test fixture or a component test.
Doctor prints a note with the reason for a waived missing file. It still
runs all other checks. Empty reasons, duplicate paths, paths that exist and
paths outside the product's active expected-file lists fail doctor. The
active lists depend on the product's flavors, capabilities and quality profile.
Waiver paths use forward slashes relative to the product root. Doctor
normalizes separators and `.` components and rejects absolute paths and `..`.

```toml
[doctor]
waive = [{ path = "web/e2e/tests/qa-console.spec.ts", reason = "Every browser test uses the console fixture in web/e2e/tests/qa.ts" }]
backend_manifest = "backend/Cargo.toml"
backend_dockerfile = "backend/Dockerfile"
backend_dockerignore = "backend/.dockerignore"
migrations = "database/migrations"
keycloak_realm = "docker/keycloak/realm-export.json"
keycloak_policy = "docker/keycloak/realm-policy.json"
keycloak_reconcile = "docker/keycloak/reconcile.json"
keycloak_policy_tool = "tools/keycloak_policy.py"
keycloak_reconcile_tool = "tools/reconcile_keycloak.py"

[doctor.sources]
backend_limits = "backend/crates/sl-domain/src/policy.rs"
worker_entry = "backend/crates/sl-bin/src/bin/jobs.rs"
worker_tests = "backend/crates/sl-bin/tests/jobs.rs"
auth_tests = "backend/crates/sl-api/tests/oidc.rs"
pkce_login = "tools/login.py"
mobile_sign_in = "mobile/app/(auth)/login.tsx"
mobile_auth = "mobile/src/services/session.ts"
mobile_auth_tests = "mobile/src/services/session.test.ts"
mobile_local_data = "mobile/src/storage/partition.ts"
mobile_persistence = "mobile/src/storage/identity.ts"
keycloak_policy_tests = "tools/tests/policy_test.py"
keycloak_reconcile_tests = "tools/tests/reconcile_test.py"
```

A source override limits the check to that file. The file must still contain
the checked wiring; an existing empty file does not pass. Without an override,
Doctor looks for these symbols:

| Source key | Required content |
| --- | --- |
| `backend_limits` | A shared limits check such as `check_measurement`, or a measurement such as `trimmed_unicode_scalar_count` used by product validation |
| `worker_entry` | A `main` function using `ProcessKind::Worker` |
| `worker_tests` | `WorkerRunner` or a PostgreSQL test database fixture |
| `auth_tests` | `check_auth_router_conformance` or `MockOidcServer` |
| `pkce_login` | Optional developer login helper. Check `code_challenge` and `S256` when a path is declared. |
| `mobile_sign_in` | `signIn`, `signInWithOidc` or `login` in an app route or its re-exported screen |
| `mobile_auth` | `createExpoOidcClient`, `createNativeOidcClient` or `NativeOidcClient` |
| `mobile_auth_tests` | `signIn` or `signInWithOidc` in a test |
| `mobile_local_data` | `ScopedPersistenceRegistryStore` |
| `mobile_persistence` | `ScopedPersistenceLifecycle` |
| `keycloak_policy_tests` | unittest coverage of `validate_realm` |
| `keycloak_reconcile_tests` | unittest coverage of `load_reconcile_config`, `validate_inputs` or `RealmReconciler` |

Doctor requires the local Redis URL when backend source uses a Redis-backed
adapter. OIDC alone does not require Redis. PostgreSQL-backed rate limiting can
omit that URL.

Doctor scans MCP wiring in the backend's declared Cargo packages, including
split router, configuration and tool-definition modules. Override individual
checks under `[doctor.sources]` with `mcp_router`, `mcp_config`, `mcp_tools`, or
`mcp_drift`. Each value is a path relative to the product root. Doctor checks
symbols in those files and continues to report missing wiring.

## Platform receiver

```sh
baukit new my-product --backend --platform
baukit new my-product --backend --platform --auth oidc --worker --web --mobile
```

`--platform` requires `--backend`. It adds `capabilities.platform = true` and a
`[platform]` section containing only the product migration path. Doctor uses
that path to check the schema. Hub URLs, source identifiers, receiver secrets,
JWKS settings and service tokens are backend runtime configuration, so the same
source tree can run standalone or connect to different deployments. The generated
`.env.example` and `docs/platform.md` list those settings. Without hub settings,
reads return free entitlements and the receiver route is disabled.

The binary composes `PostgresPlatformInbox`, `PostgresEntitlementCache`, the
verified HTTP ticket source and the product's `PlatformEvents` port. Authenticated
products also delete entitlement cache rows in the account-erasure transaction.
The daily maintenance run purges receipts after 30 days. With `--worker` it is a
job. Without a worker, a CronJob of the chart runs the generated `purge` binary.
Never keep receipts for less than 30 days.

Existing products use the same `new --into-existing` conflict workflow described
above. Add the capability and next migration path to the product manifest:

```toml
[capabilities]
platform = true

[platform]
migration = "backend/migrations/0045_platform.sql"
```

Generate a reference product with the same flags in an empty directory, then copy
the migration under that next number and review the config, adapters, binary
composition, erasure, OpenAPI and deployment changes. `--into-existing --platform`
adds missing files and reports modified files; it preserves the existing manifest
and uses its recorded platform migration path. Without a `[platform]` entry, it
allocates the next free migration number in the migration directory, including
any `doctor.migrations` override. Add that path to the preserved manifest when
applying the capability changes. There is no capability mutation
command. Run `baukit doctor` after applying the changes.

Web and mobile templates have no entitlement checks, so this option adds no
frontend code. The generated guide shows `verifyTicket` from
`@baukit/suite-client/entitlements` for products that add offline checks.
See [receiver adoption](../docs/platform/platform-receiver.md).

## Platform architecture and observation

`baukit platform architecture --write` (or `--check`) maps which app calls which
app, platform component and external service from a Flux GitOps repository and
each app's `data-inventory.toml`. It writes `docs/platform-architecture.md`,
`docs/platform-architecture.json` and `platform-map.lock`; `--png DIR` renders
the diagrams. `baukit platform observe` compares the map against Prometheus and
writes `observed.json`. See the [CLI guide](../docs/guide/cli.md) for flags.
