# Changelog

## [Unreleased]

## [0.56.0] - 2027-01-02

### Added

- `baukit check web-image-inputs` fails when a TypeScript or JavaScript file that the web build reads imports a file outside `web/` that the web image does not copy. Before, only the image build found it. Add the path to `[web.image] extra_inputs` and run `baukit generate dockerfile`.
- `baukit check job-write-fence` reports a worker whose jobs write outside every write fence. Such a worker compiled, and each write of a job failed at run time with `NoWriteFence`. Give the `WorkerRunner` `baukit_erasure::SystemWrites::new(handler)`.

### Removed

- `baukit doctor` no longer prints a note when `@playwright/test` is missing. The sign-in page tests bring their own browser.

## [0.55.0] - 2026-12-31

### Added

- `baukit check` knows the `baukit_auth_erased_sessions` table and its purge through `baukit_auth::purges`.
- New platform products get `backend/migrations/0046_platform.sql`.
- `baukit check security` reports a TimescaleDB policy whose hypertable or continuous aggregate belongs to a role that the migrations create with `NOLOGIN`, because TimescaleDB starts no job for such an owner.
- `baukit check maintenance` knows the table `platform_member_people` and expects `baukit_suite::platform::member_copy::member_sweep` in the recurring jobs of the worker.

### Changed

- `baukit generate dockerfile`: in a product with a backend and sign-in, the web image also copies each `openapi.consumers` file outside `web/`, because the type check of the account pages' tests reads it. `--check` fails until you generate the files again.

## [0.54.0] - 2026-12-31

### Breaking

- The default cache probe `rustc-nightly` is removed from the gate settings check; remove `rustc-nightly` from `[quality.cache.steps]` or probe lists unless defined under `[quality.cache.probes]`.

### Added

- `baukit platform architecture --write|--check` maps which app calls which app, platform component and external service from a Flux GitOps repository and each app's `data-inventory.toml`. It writes `docs/platform-architecture.md`, `docs/platform-architecture.json` and `platform-map.lock`, and `--png DIR` renders diagrams.
- `baukit platform observe` compares the platform map against calls seen by Prometheus and writes `observed.json`.
- `baukit.toml` accepts `android_engine` under `[quality]` (`google` by default, or `apksim`).
- `baukit check data-inventory` adds `recipient_id`, `config`, `side`, `apps` and `hosts` under `[egress.*]`, adds `[ingress.*]`, ships a catalog of 34 recipients, reads `UnguardedCalls` destination names and expects `[egress.audit-archive]` when the backend depends on `baukit-archive-s3`.
- `baukit check patterns` scans JavaScript files and reports `skipWaiting()` calls outside a `message` listener (`js-skip-waiting`, `ts-skip-waiting`).
- `baukit check test-programs` fails when a test program implements `ApiPorts` more than once unless listed under `[test-programs.port-sets]` with a reason.
- `baukit check security` reports a database login that gets `INSERT`, `UPDATE`, `DELETE` or `TRUNCATE` on the audit archive tables through a grant on all tables.
- `baukit check maintenance` knows `credential_usage`, `spend_holds`, `pending_actions` and the archived activity request tables. The metric catalog includes `webhook_requests_total`.
- New platform products get `backend/migrations/0045_platform.sql`.
- `baukit doctor` notes when `make keycloak-theme-browser-test` cannot run because no `package.json` of the product lists `@playwright/test`. The note does not fail doctor.

### Changed

- `baukit check data-inventory` fails on a vendor SDK, an allowed browser origin or a recognised vendor webhook without an entry.
- The `rust-boxed-future` lint rule allows the return type of `HttpService::call` in `object_store`.
- `docs/platform-architecture.json` keeps `[egress.*]` entries without an arrow on the app's node.
- `baukit check` and `baukit doctor` accept the same rate-limited merges. `baukit check` now fails on a route added after the limiter, as in `rate_limited(x, limits).route(..)`.

### Fixed

- Running `baukit new` again on a later day no longer reports a `security.txt` that differs only in its `Expires` date as a conflict. The file keeps its date.
- `baukit check data-inventory` no longer misses egress clients whose name is not a string literal or the `flagd` destination of `baukit-flags`. It ignores comments and test modules when reading egress destinations and resolves `npm:` aliases.
- `baukit policy check` keeps `null` in the values of a `HelmRelease`, so removed chart defaults stay removed.
- `baukit platform architecture` follows `ExternalName` services to their target and lists policies for namespaces that no manifest creates under "Gaps".
- `baukit platform observe` rejects unsafe `destination` labels before writing edges, evidence or gaps.
- `baukit compliance inventory init` names a Rust file it cannot read.
- `baukit check test-programs --root .` works outside a git repository.
- `baukit doctor` follows an MCP router function into a module of a binary below `src/bin/`, also with `#[path]`.

## [0.53.0] - 2026-12-29

- `baukit check localization` compares translation catalogs in JSON when `baukit-check.toml` has `[localization]`. It reports missing and extra keys, empty values, placeholders that differ from the reference locale, and texts of several words that are the same in both languages. Plural keys need exactly the forms of their language, `_many` in Spanish for example, and a catalog file that only a translation has is a finding. A form may have the placeholders of the same form or of `_other` in the reference. Where `_one` also stands for numbers above 1, as in Russian, it needs those of `_other`. A pattern may name `{locale}` more than once.
- `baukit doctor` knows `[quality.admission.quiet_steps]`, the load limit of a single gate step, and fails on an unknown step, a light step and a value that is not above 0 and below `max_load_per_core`.
- `baukit check template-files` expects `docs/gate-shared-host.md` in a product with the strict profile.
- `baukit models trace` and `baukit models verify` say why a line was rejected when a logged value or a missing key kept the model from taking the step: `rejected at line 2: hi is 7 in the trace, the model expects 1`. Before, the line ended after the number.
- `baukit models trace` and `baukit models verify` report a schema error with a long message as `invalid at line N` with the message. Before, TLC broke the message into several lines and the verdict was `error`.
- The `SyncPull` trace spec rejects a `Begin` whose `isolation` is neither `RC` nor `RR`. Before, it read any other value as `RC`.
- `baukit new` with sign-in writes the access rules of the API into `access.rs` of the API crate and lists the permissions in `backend/permissions.json`. A route without a rule answers 403.
- The auth template adds `0032_baukit_auth_api_tokens.sql`, `0033_baukit_auth_client_grants.sql`, `0034_credential_owners.sql` and `0035_baukit_activity.sql`, so new platform products get `backend/migrations/0036_platform.sql`. Existing products keep the path recorded in `baukit.toml`.
- `baukit doctor` accepts an MCP router that the backend adds with `late.push(mcp)`.
- `baukit doctor` looks for `permissions:` in the MCP tool definitions. Before, it looked for `required_scopes:`.
- `baukit check maintenance` asks for `baukit_audit::activity_purges` when a product has the table `baukit_activity_entries`.
- `baukit models verify --mutants` runs each paired test once without a mutant and judges its mutants only when the test passes and the model accepts its traces. Otherwise one error names the test and its verdict. Before, a recorder that left out a state key made every mutant look caught.
- `baukit models verify --mutants` counts only a rejected trace as a catch. An `invalid` trace is an error, also next to a rejected one, because the mutant damaged the recording. Such a mutant needs a bug that leaves the logged lines complete.
- `baukit doctor` fails when `[quality] mutants_first` names a path that is no file under `backend/`. Before, only `scripts/mutants.py` did, hours later in the weekly run.
- `baukit doctor` checks `[quality.mutants_budget_seconds]` and `[quality.mutants_fixtures]`. It fails on an unknown budget key, a budget that is no integer above 0, and a fixture whose command is no array of strings that starts with a program.
- `baukit models trace` and `baukit models verify` check the golden traces in `models/<Name>/traces` against the spec that baukit ships when that folder has no spec. A trace folder for which nobody has a spec fails. Before, both commands skipped these folders without a message.
- `baukit new` refuses a mobile app named `clerk` with Clerk sign-in. The name becomes the scheme of the app's links, and Clerk returns from sign-in on Android through `clerk://`, so the app took its own links for that return. `baukit doctor` fails when `scheme` in `mobile/app.config.ts` leads to the same clash.
- A product on a local checkout takes `@baukit/localization-core` from that checkout. Before, `@baukit/api-runtime` brought the version from npm.
- `baukit doctor` looks through a `ToolService` that only forwards to another one, so a wrapper no longer counts as registered tools.
- `baukit doctor` requires `web/e2e/tests/svg-text-contrast.ts` in every web app. The axe scan uses it for text in an `<svg>`.
- `baukit new` gives a product with sign-in and a backend the settings screenshots of that kind of product. Before, it wrote those of a product without a backend, and `pnpm test:screenshots` failed.

## [0.52.0] - 2026-12-25

- `baukit new` with a web or mobile app writes a `mise.toml` that pins Node 26.15.1 and corepack 0.37.0, and its workflows and web image use the same Node. Before, `mise.toml` pinned neither, the workflows used Node 26.10.0 and the image 26.14.0.
- A cache folder that git ignores, such as `.ruff_cache`, no longer gets from the templates of the checkout into the program. Before, `baukit new` failed with `is not UTF-8`.
- `baukit check` reports a migration that lets a login other than the owner change `_sqlx_migrations`, `baukit_audit_entries`, `baukit_audit_heads` or `consent_records`. The audit purge may keep `UPDATE (payload)` on `baukit_audit_entries`.
- `[quality] affected_replaces` lists globs of `[quality.affected]` that replace the wider ones instead of adding to them, and `[quality.cache] image_inputs` lists files that a `step_images` of the product reads or that a copied, untracked folder is made from. `baukit new` writes `affected_replaces` for a strict product with a mobile app. `baukit doctor` fails for a glob that `[quality.affected]` lacks.
- `baukit generate dockerfile`: two checkouts that share a Cargo target cache no longer get each other's program. Cargo compares only file times, and `COPY` keeps them. The build now gives every file that differs from the last build in the cache a new time. The cache id ends in `-cargo-target` instead of `-target`.
- `data-inventory.toml` takes `[reports.<name>]` for data an app sends that ends in no table, and the store purpose `diagnostics`. `baukit compliance render` writes each report into the iOS privacy manifest, the Play answers and the record of processing. `baukit check data-inventory` fails when an app uses the baukit telemetry client without an entry.
- `baukit doctor` also compares the local API port in `mobile/src/api-base-url.ts` of a mobile app without sign-in. The address of the API moved there from `mobile/src/api.ts`.
- `[auth] open_registration = true` in `baukit.toml` opens the registration of a new product with Keycloak: the realm allows it, and the sign-in screens of the web and mobile app offer "Create account". `baukit new` refuses it with Clerk or WorkOS.
- The tools that `baukit` downloads start again when the connection drops, up to three times. Before, `curl` gave up at once on a dropped connection.
- `baukit check data-inventory` fails when a synced table has a unique key without its owner. A synced table has the columns `revision`, `deleted_at` and `owner_id` or `user_id`. With both, `owner_id` is the owner. `[data-inventory.global-keys]` in `baukit-check.toml` accepts a table with a reason.
- `baukit check maintenance` also covers synced tables whose owner column is `user_id`, so a product with such tables can get new findings. The rule now also finds the tables of a `TombstoneTable` list that a macro builds, or that takes the names from a field.
- The auth template adds `0028_identity_erasure_subject_key_index.sql` and `0029_identity_erasure_subject_keys.sql`, and the backend adds `0031_app_role_grants.sql`, so new platform products get `backend/migrations/0032_platform.sql`. Existing products keep the path recorded in `baukit.toml`.
- `baukit check protocols` is new. It fails on a table with a lease or a claim, a web lock or a `BroadcastChannel` that has no entry with a model and a test in `models/protocols.toml`. `[protocols] max-without-model` limits the entries without a model and is 0 by default. A lease table can use the shared model `baukit:Lease`.
- `baukit check overflow` is new. It fails when a Cargo workspace does not set `overflow-checks = true` for release builds.
- `baukit check login-theme` is new. It works out the text colors of a Keycloak login theme in light and in dark and fails below a contrast of 4.5:1.
- `baukit check test-programs` fails on a Rust file under `tests/` that no target compiles and on one under `src/` that no `mod` line reaches.
- `baukit check proofs` requires `Guards:` and `Mutant:` lines in each TLA+ model of a product. It also reads `Actor:`, `Store:`, `Ghost:`, `Hide:`, `States:`, `Scenario:` and `Omits:` lines and fails on one that does not follow the grammar.
- `baukit check observability` fails when a dashboard or an alert reads `_bucket` of a product histogram without buckets.
- Breaking: `[patterns] adapter-crates` in `baukit-check.toml` is a table with a reason for each crate, no longer a list. `[docs] max-lines` above 400 needs `max-lines-reason`, and an unknown kind under `[suppressions.max]` is a config error. An entry that no finding needs fails, for example an adapter crate or an allowlist entry for a file without a limit.
- `protocols`, `overflow` and `login-theme` take a level, excluded paths and waivers with a reason in `baukit-check.toml`. The summary counts them, and one that hides no finding fails. `docs/guide/check-settings.md` lists every setting.
- The rules `ob-service-span` and `ob-adapter-span` accept a method with `skip_all` whose whole body is `baukit_trace::log_failure(async { .. }).await`.
- Every pattern rule for Rust that skips test files now skips `tests_*.rs` and `*_tests.rs`.
- Breaking: a trace line must have every key in the `state` of its event. Name a key that can be missing in `optional`. The operator `HasKeys` in `BaukitTrace.tla` says which lines need it. See `docs/migrations/trace-state-keys.md`.
- `baukit models coverage DIR` names every model and trace event without a line in the traces that a test run wrote under `DIR`.
- `baukit models verify` ends with one verdict each for event names, paired traces and golden traces. Before, it could print `model-traces: ok` when the paired traces failed.
- `baukit models check` and `baukit models trace` accept a verdict of TLC only with the matching exit status. Before, a crash after that line passed.
- `baukit generate dockerfile` writes the `docker/dockerfile` frontend with its digest, so BuildKit asks no registry for it once it has it.

## [0.51.4] - 2026-12-23

- `baukit check data-inventory` accepts `ALTER DEFAULT PRIVILEGES` in a migration, as it does `GRANT` and `REVOKE`. A product can now give its API a database login without the rights of the owner.
- The auth template adds `0027_identity_erasure_cancelled_job.sql`, so new platform products get `backend/migrations/0028_platform.sql`. Existing products keep the path recorded in `baukit.toml`.
- `baukit doctor` compares the ports the API listens on in `compose.yaml` with the container ports published for them. It fails when `backend`, `api` or `trace-api` lacks the `__HTTP__PORT` or `__OPS__PORT` that unequal `host` and `container` values need.

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

## [0.51.0] - 2026-12-18

## [0.50.0] - 2026-12-17

## [0.49.3] - 2026-12-17

## [0.49.2] - 2026-12-16

## [0.49.1] - 2026-12-16

## [0.49.0] - 2026-12-15

- `[gate.remote.STEP]` in `baukit.toml` takes `workers`, the most workers the step gets on another host.

## [0.48.0] - 2026-12-14

- `baukit check maintenance` compares the columns of a table with the crate's migration, so a product's own `oauth_states` or `data_subject_export_parts` needs no entry. Remove entries under `[maintenance.unpurged-tables]` that the check now reports as unneeded.
- `baukit check maintenance` finds `purges()` on a job store that a function in another file builds.
- `baukit check maintenance` fails when values under `deploy/` set `maintenance.enabled: true` and the API image does not hold `/app/purge`, or the program `maintenance.command` names.
- A new backend without a worker builds `purge` into its API image. Its `baukit.toml` had no `[backend.image]`, so the maintenance `CronJob` failed on every run.
- Breaking: `baukit check patterns` has the new rule `rust-sql-limited-lock-in-subquery`. It fails for an `UPDATE` or `DELETE` with `IN (SELECT ... LIMIT ... FOR UPDATE)`, in Rust strings and `.sql` files. PostgreSQL may run that `SELECT` once per row and change more rows than the limit. Select the batch in `WITH batch AS MATERIALIZED (...)` and filter by `IN (SELECT id FROM batch)`.
- `baukit doctor` follows an MCP router that you pass straight to a helper, as in `limited(platform, mcp_router(config).await?)`, and a helper that lists its routers in an array and merges each one. It reported a missing router merge for both.
- `baukit release check --registry-address HOST=ADDRESS` looks up the images of a registry at another address, for example when a tunnel publishes it on another port. TLS and the digests are checked as before.
- Breaking: `[store].account_deletion_url` in `data-inventory.toml` is a table with `testing` and `production`, and a plain string no longer loads. The Play Data safety answers carry the production link. With `[release] live = true` `baukit check data-inventory` fails when the production link is missing or equals the testing one, before that it prints a note.
- `baukit doctor` fails on a `public/sw.js` or `src/sw.ts` that calls `createFetchHandler`, which `@baukit/pwa-web` 0.45 removed. Before, the worker threw in the browser and nothing in the product named the cause.
- Breaking: the gate steps `deploy-values` and `deploy-config` fail for an overlay whose HelmRelease installs no `baukit-app` chart, also with `released_by = "external"`. They now follow `spec.chartRef` to the OCIRepository, so they check values that they skipped before without a message.
- Breaking: `deploy-values` fails when the target of a kustomize patch matches no resource. kustomize ignores such a patch. Delete it or correct its target.
- The overlays of a new platform product without a web app no longer patch an HTTPRoute that the chart does not render.
- The gitops README of a platform product says that a patch on the API HTTPRoute matches nothing under a canary.
- `deploy-values` also finds the shared Redis URL in a Secret that only `api.existingSecretRefs` names.
- A new web product without a backend that signs in with Clerk or WorkOS no longer gets `web/e2e/faults` and `web/e2e/playwright.faults.config.ts`, which imported a config the product does not have. Delete both there.
- `callers` in `data-inventory.toml` takes `outside-chart` for a process that the chart of the product does not deploy, such as a backup job. `docs/architecture.md` draws it in its own zone.

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

- `baukit check security` accepts `api.merge(push_sign_off_router(..))` of `baukit-push` in a bin crate, because that router brings its own rate limiter.
- `baukit check maintenance` says for a synced table that every client must rebuild on a 409 `resync_required` before you purge tombstones, and that the rows can stay instead.
- The gaps section of `docs/architecture.md` has plainer sentences. Run `make architecture` after the CLI bump, because `baukit check architecture` compares the text.
- `baukit check observability` and `check-metric-names.py` accept the six `kube_cronjob_*` metrics that the maintenance alerts read, without an allowlist entry.
- New backends get `scripts/baukit-commit.py`, which `scripts/check-release.sh` calls.
- `baukit.toml` takes `[quality.tiers] release_run_only`, and doctor rejects a name in it that `release_only` does not list.
- The nightly workflow of new strict products opens an issue when a scheduled run is red and closes it after a green one. `baukit doctor` expects `scripts/nightly-issue.py` and its test.
- Breaking: `baukit check data-inventory` fails when `account_deletion_url` names `example.com` or another reserved name, `localhost` or an IP address. The value `baukit new` wrote gives a note and fails once `baukit.toml` sets `[release] live = true`. Set the public page where a user deletes the account.
- `baukit doctor` warns, and does not fail, about each mobile screen that still shows the template label `BAUKIT MOBILE`. Put the name of your product there.

## [0.46.0] - 2026-12-14

- `baukit check template-files` tells you to move a change of a skill into a skill of your own. It named `scripts/quality-gate.local.sh` for every file.
- `baukit check` has the new rule `test-programs`. It prints a note, and does not fail, for a crate with more than ten integration test programs.
- `baukit check model-traces` finds a trace test that is a module of `tests/main.rs`.
- New backends link their integration tests into one program, set how much debug info each profile keeps, and run cargo through `scripts/rust-builder.sh` with the pinned Rust version. See `docs/migrations/rust-builds.md`.
- The manifest knows `[gate.remote.STEP]`, the gate steps that may run on another host. See `docs/migrations/gate-remote-steps.md`.
- `baukit doctor` reports a `[gate] compiler-cache` that is no boolean and a `[gate] nextest-threads` below 1.
- New products use Rust 1.100.1.
- `baukit check model-traces` accepts TypeScript emission points outside `*.test.ts` files, for test kits. A test of the same package still has to create the `TraceRun`.
- New `baukit models verify` runs the paired tests that `models/verify.toml` declares and fails when an event of a trace spec has no emission point, a test writes no trace line, or TLC rejects a trace. `--mutants` plants the bug each test declares and fails when its traces still pass. See `docs/migrations/model-traces-step.md`.
- The gate of new products no longer keys its cached passes on the installed Playwright browsers, so a browser installation does not make every step run again. `playwright-browsers` is no default probe name anymore.
- `baukit generate release-age-excludes` prints the version of the CLI. Before, it printed the version the product still pinned, so a run before the bump gave entries for the old release.
- The auth template adds `0026_identity_erasure_job_trigger.sql`, so new platform products get `backend/migrations/0027_platform.sql`. Existing products keep the path recorded in `baukit.toml`.
- The new rule `rust-egress-error-catch-all` fails `baukit check patterns` when a `_` arm on `EgressError` hides an open circuit breaker. See `docs/migrations/egress-error-arms.md`.
- The PostgreSQL tests of new backends run with the app clock behind and ahead of the database clock, through `baukit_test::check_clock_skew`.
- `baukit release check` asks the registry for every digest the GitOps overlays pin. It fails when one is missing, when a product image was built with another Baukit version than the `baukit-app` chart of its overlay, and when the registry cannot be reached. `--between-releases` prints the last two instead.
- Breaking: `baukit generate dockerfile` writes the label `dev.baukit.version` into every image that runs, so `baukit generate dockerfile --check` fails until you generate the files again. See `docs/migrations/release-check-and-image-start.md`.
- The default `[quality.affected]` table no longer selects `images` for `backend/crates/**` and `backend/Cargo.toml`. The `images` step of new products runs always and looks at the changed files itself.
- `baukit new` renders every agent skill that fits the product's capabilities into `.claude/skills` and `.agents/skills`, and `baukit check template-files` owns them. See `docs/migrations/product-skills-and-docs-check.md`.
- Breaking: `baukit check agent-docs` fails when `CLAUDE.md` names a skill that `.claude/skills` or `.agents/skills` lacks, and on a link that leaves the repository.
- Breaking: `baukit check docs` finds trackers by folder, name and content. A plan needs an issue link and an end date at most 60 days away, and code may not read it. Docs longer than `[docs] max-lines`, home directory paths, other baukit versions and owner TODOs in the threat model of a live product fail too.
- `docs_policy = "enforce"` under `[quality]` in `baukit.toml` adds the `docs` rule to the product's gate. New products have it.
- New products stop outside local without the address of PostgreSQL, and with sign-in of Redis, or when it points at localhost. Every binary takes `--check-config`, and the new gate step `deploy-config` runs it for each process of each overlay. `baukit new` adds the step to `"deploy/**"` in `[quality.affected]`. See `docs/migrations/startup-configuration-checks.md`.
- New products with sign-in list `backing/redis-dedicated` in both overlays. Before, a product without a web app, and production with Clerk or WorkOS, rendered an API without a Redis URL.
- The overlays of new Clerk and WorkOS products set `AUTH__ISSUER`, `AUTH__JWKS_URI` and `AUTH__CLIENT_ID` in `config.overrides` instead of `api.env`. Before, the migration Job and the worker got no issuer and stopped at startup.
- `baukit check maintenance` fails when a migration creates a table whose rows expire and no code purges it. `[maintenance.unpurged-tables]` in `baukit-check.toml` keeps a table, with a reason. See `docs/migrations/maintenance-purges.md`.
- Breaking: `baukit check security` requires a call of `assert_subject_erased` in a product with sign-in.
- Breaking: new backends purge every expiring table in one daily run, in the worker or through the `purge` binary and the chart's `maintenance` CronJob. `purge` replaces `platform-purge`.
- `[quality.allow_empty]` in `baukit.toml` names the gate steps that may check nothing, each with a reason. New strict products get the entries of their empty steps, and `baukit doctor` reports a name that is no gate step.
- `baukit doctor` expects the gate scripts `gate_counts.py`, `step_count.py` and `test-inventory.py` with their tests.
- Breaking: `baukit policy check` and the `policy` rule fail for a CNPG Cluster without a running ScheduledBackup and for a PersistentVolumeClaim, a StatefulSet with claim templates or a bucket that names no backup CronJob. The annotations `baukit.dev/backup: none` and `baukit.dev/backup-reason` opt an object or a whole overlay out. See `docs/migrations/backup-check.md`.
- `baukit policy check` accepts a Service that selects the pods of a CNPG Cluster in the same render. Before, every overlay with the template's `backing/postgres-dedicated` failed `bundle-service-selector` on its metrics Service.

## [0.45.0] - 2026-12-13

- Generated mobile products check the Mac in `make qa-ios-setup`, boot the Simulator with Xcode 27, and fail `make e2e-ios` when the app crashed or a flow failed.
- Generated iOS apps start when Xcode 27 builds them. Before, iOS 27 ended them at launch, because Expo 57 leaves the UIKit scene life cycle off by default.
- The `rust-raw-net-client` finding names `baukit_egress::GuardedGrpcChannel` for gRPC over TCP. The note alone changed.
- Breaking: `baukit policy check` and the `policy` rule check plain manifests. Every object of a `deploy/gitops` overlay goes through the policies, in one bundle with the `baukit-app` releases of its namespace. Before, an overlay without a release passed with a note, and the check dropped plain objects next to a release without a word. A product without `deploy/values.yaml` is checked when it has an overlay. Objects of other charts, encrypted Secrets and other gaps get a note. A namespace counts as a tenant unless the overlay renders its Namespace without the tenant label or `[policy] non-tenant-namespaces` in `baukit-check.toml` lists it. See `docs/guide/cli.md`.
- The profile of an overlay with several `baukit-app` releases in one namespace is named after the overlay, no longer once per release. A `chartRef` to a source whose URL ends in `baukit-app` counts as a release of the chart. The `policy` rule reports findings of an overlay under `deploy/gitops` instead of `deploy/values.yaml`.
- `baukit keys new FILE` puts a new root key into a SOPS file and moves the current one to `previous`. Another run before the merge changes nothing. `baukit keys status FILE` shows the age of the root keys and whether the previous one may go. `docs/runbooks/app/root-key.md` covers a planned change, a leak, a restore and a lost root key.
- Breaking: new products seal browser sessions with data keys in PostgreSQL. `data_keys.root_key` replaces `auth.browser_session.credential_keys`, the API and the worker rotate the keys, and `POST /admin/keys/rotate` starts a rotation early. The route records each request as `config_changed` in the audit log. See `docs/migrations/managed-data-keys.md`.
- Breaking: new products hash erased subjects and idempotency keys with the data key ring `erasure_hashes`. `auth.erasure_hash_key` and `<PREFIX>__AUTH__ERASURE_HASH_KEY` are gone, and `POST /admin/keys/rotate` rotates the ring on request. Migration `0025` fails while erasures hashed with the old secret exist. See `docs/migrations/managed-data-keys.md`.
- The auth template adds migrations `0021` to `0025` for the data keys, so new platform products get `backend/migrations/0026_platform.sql`. Existing products keep the path recorded in `baukit.toml`.
- `[egress.*]` entries of `data-inventory.toml` take `callers`, a list of `api`, `worker` and `migration-job`. `baukit architecture` draws each external call from those processes, with only the data classes their entries send. An entry without `callers`, or with a process the product does not run, is a line under `## Gaps` without an edge. Any other value is an error.
- `rust-sql-unscoped-by-id` is an error instead of a hint. It reports a read or delete by `WHERE id = $1` alone in a function that takes an id and no owner, transaction or connection. `[patterns.global-tables]` in `baukit-check.toml` lists the tables without an owner, each with a reason. An entry without a reason, or one that no query needs, fails the check.
- `baukit check patterns` follows imports through nested groups and renames. `use tonic::{transport::{Channel, Endpoint}}`, `use reqwest::Client as Http` and `use axum as web` passed before. This covers `rust-raw-net-client`, `rust-raw-http-client`, `rust-raw-server`, `rust-raw-db`, `rust-raw-redis` and `rust-ambient-time-rng`, and the renamed names of `rust-async-trait`, `rust-box-leak`, `rust-boxed-future`, `rust-clone-call`, `rust-dyn-port`, `rust-rc-refcell`, `rust-secret-debug` and `rust-sql-assert-safe`. A product can get new findings.
- `rust-raw-db` reports `sqlx::PgPool::connect(..)` written with its crate, and `query(..)` after `use sqlx::query`. A command in `src/bin/` opens its pool with `baukit_ops::connect_for_migrations`. The rule skips `scripts/`, and the rules that skip `*_tests.rs` files also skip `*_tests/` directories.
- The pattern rules no longer report a `Client::new()`, `serve(..)`, `Instant::now()` or `rng()` whose name the file imports from elsewhere, or a boxed `std::error::Error` under another name.
- The new rule `rust-email-claim-unverified` fails `baukit check patterns` when a function reads the `email` claim of a `Principal` and never reads `email_verified`.
- The protocols table of `docs/architecture.md` lists `JobLease` only for the processes that run jobs, `MembershipCache` only with sign-in, and `SuiteLink` only with an `[egress.suite-peer]` entry, between the callers and the peer apps. Run `make architecture` and commit the file.
- New web products get `make ui-explore`, which clicks and types at random in the e2e build and checks the properties in `web/e2e/explore/`, and a weekly workflow that runs it. Except for `spec.ts`, the files of that directory are template-owned, so `baukit check template-files` requires them in every web product.
- A signed-out visitor who opens a detail link sees the sign-in button in new products with sign-in. Before, the page said "Loading detail" forever.
- A sign-in that cannot start shows a message in new products with sign-in. Before, the button did nothing and the browser reported an unhandled rejection.
- `baukit new` writes `[quality.mutants_budget_seconds]` to `baukit.toml` for a strict product with a backend, and adds `scripts/gate_main_branch.py` and its test to strict products.
- `baukit new` copies PNG files of a template byte for byte, so the web template ships screenshot baselines.
- Products with `--auth oidc` get `backend/tests/local_realm.rs`, which deletes a user of their own `keycloak/realm.json` through the backend's service account. Clerk and WorkOS products already had the file for their sign-in test.
- Breaking: `baukit check security` fails a product with sign-in that does not call `assert_cross_tenant_denied` or `assert_auth_negative_suite` of `baukit-test`. It reads the OpenAPI document to decide which one the product needs. See `docs/migrations/security-check-rules.md`.
- Breaking: `baukit check security` fails on a secret in the environment of a manifest, `subPath` on a Secret volume, a projected ServiceAccount token without an audience or above 3600 seconds, and a database URL without `sslmode=verify-full` outside local stacks. `[security.env-secrets]` in `baukit-check.toml` accepts a manifest whose program reads only its environment, with the reason.
- `baukit check security` fails on a Dockerfile that runs `cargo --manifest-path` in a directory where Cargo does not read the `.cargo/config.toml` of that manifest.
- The template rejects a NUL character in text with 400 `validation_failed`. An item name with one answered 503 before.
- The OpenAPI document of new products states the length and the characters of an item name, the page size range of `GET /sync/items` and the accepted `Idempotency-Key` of `DELETE /me`. With `--platform` it also describes the event envelope of `POST /platform/inbound`.
- `baukit doctor` and `baukit new` reject a relative `PLAYWRIGHT_BROWSERS_PATH` in `[quality.ci.env]`. The browser install runs in `web/` and the gate in the repository root, so a relative path named two directories.
- New products install Corepack in their workflows from the lockfile in `.github/corepack` and keep every Playwright browser in `~/.cache/ms-playwright`. The template changelog names the files to copy.

## [0.44.0] - 2026-12-12

- The `rust-raw-server` finding names `baukit_runtime::serve_tls` for a listener that terminates TLS itself. The rule matches the same code as before.
- `rust-raw-db` accepts `sqlx` queries in files named `sqlite.rs` or `sqlite_*.rs` and in directories named `sqlite/`, for an adapter that reads a SQLite file. Move such queries into one.
- The auth template adds `0020_identity_erasure_operation_requeue.sql`, so new platform products get `backend/migrations/0021_platform.sql`. Existing products keep the path recorded in `baukit.toml`.
- `baukit check runbooks` reports errors instead of notes. baukit's own runbooks tag a triage block each.
- Doctor accepts `[quality.cache] opt_in_probes` and rejects a name in it that `[quality.cache.probes]` does not define.
- `baukit_http::capture::CaptureLayer` records requests that carry `x-baukit-capture: 1` into redacted NDJSON cassettes when `[replay] capture = true`, and refuses to start with capture on in production. Cassettes live in a 0700 directory as 0600 files, one per request id, and the layer purges them after 7 days. Secret headers become a marker, JSON fields on `redact_fields` and query values become keyed HMAC-SHA256 hashes, and other bodies keep only their length and hash. `baukit_core::capture` holds the cassette format, and `baukit_test::replay::load` refuses an unknown format or another key.
- `GuardedClient::with_transport(EgressTransport::Cassette(..))` answers calls from a cassette in recorded order and fails an unrecorded call with the new `EgressError::Unrecorded`. Inside a captured request, `execute` records each call, and the job stores record the payload of each job they create.
- `baukit check replay-redaction` fails when `[replay] redact_fields` in a `config/*.toml` file misses a column `data-inventory.toml` classifies as personal or as a credential.
- The cassette store refuses a request id that is not a file stem and never replaces an existing cassette; a reused `x-request-id` gets no cassette and a warning.
- `baukit_test::replay::run` replays a cassette's inbound request against an app built with the cassette's egress answers and a `SimClock` at the recorded time, and compares status and redacted body hash.
- `baukit-auth` records the verified subject in the cassette. `baukit_erasure::CassetteErasure` deletes a subject's cassettes in the erasure run and `CaptureLayer::erase_subject` outside one. Both need the directory and key the capturing process uses.
- The worker template gains `backend/tests/replay.rs`, which records a request of the product and replays it to the same status and body hash.
- The guide gains `docs/guide/replay.md`, and the `baukit-simulation` skill gains "reproduce from a cassette".
- The `rust-raw-net-client` finding names `baukit_egress::GuardedConnector` for raw TCP tunnels and `baukit_egress::UnixSocketChannel` for gRPC over a unix-domain socket. Both pass the rule, and `tonic` channels stay flagged.

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

- The CLI requires `serde` 1.0.230, because crates.io yanked 1.0.229.

## [0.43.0] - 2026-12-11

- `rust-ambient-time-rng` scans only `backend/crates/`, `rust/crates/` and `cli/src/`, so a product's fake servers elsewhere no longer fail it. `[patterns] adapter-crates` in `baukit-check.toml` lists product crates that are adapters; a name without a directory under `backend/crates/` fails `baukit check patterns`.
- `baukit check docs` reports each ADR's problems while `docs/adr/README.md` is missing, instead of only the missing index.
- The generated `scripts/contract-breaking.py` prints the working-tree schema as a repo-relative path.
- `baukit new` renders `baukit-alert-triage`, `baukit-log-analysis`, `baukit-metrics-analysis`, `baukit-postmortem` and the new `baukit-simulation` skill into products, adds `baukit check runbooks` to the product's CI and strict gate with `runbooks = "docs/runbooks"`, tags the triage blocks of the template runbooks, and adds `docs/incidents/` with a postmortem template. Products depend on `baukit-sim` as a dev-dependency and get `backend/tests/simulation.rs` and `make sim`. Upgrading: tag one First checks block per runbook before 0.44.0, when `check runbooks` findings become errors; the template CHANGELOG lists the files to copy.
- A generated `--platform` backend documents the 429, 500 and 504 responses and the `X-Request-Id` header on `/platform/inbound`, and the 413 response on the organization membership route, so its OpenAPI checks and `openapi_drift` pass. The web and mobile `stryker.config.json` files pass `baukit-format`.
- `baukit check observability` fails a dashboard panel that charts a quantile of `http_request_duration_seconds`, `egress_request_duration_seconds`, `db_pool_acquire_duration_seconds` or `worker_job_duration_seconds` without `"exemplar": true` on a target. The generated API dashboard turns exemplars on for its p95 panel.
- Breaking: `baukit check patterns` fails on `SystemTime::now`, `std::time::Instant::now`, `Utc::now`, `Timestamp::now`, `thread_rng` and `rand::rng` outside adapter crates and modules and tests (`rust-ambient-time-rng`). Read time and randomness through the `baukit_core` `Clock`, `Rng` and `SecretRng` ports. `tokio::time::Instant` stays allowed.
- `baukit observe` prints a LogQL metric query (`count_over_time`, `rate`) as one line per series with its labels, like a PromQL result. Before, it printed the sample values as log lines and dropped the labels.
- New skills `baukit-alert-triage`, `baukit-log-analysis`, `baukit-metrics-analysis`, `baukit-postmortem`, `baukit-model-based-testing` and `baukit-flags`. The triage skills carry recorded `evals/` cases, and the nightly `skill-evals` step replays them through `baukit observe` against a local server that plays Alertmanager, Prometheus, Loki and Tempo.
- `baukit-model` covers Apalache inductive invariants and the upkeep after `baukit models stale` lists a commit; `baukit-quality-gates` covers blessing snapshots; `baukit-add-endpoint` covers the oasdiff breaking check and `assert_response_matches_openapi`; `qa` keeps a feature map in `docs/qa/` and writes its report to `.qa/` instead of `docs/`.
- `[openapi] breaking_waivers` in `baukit.toml` accepts a breaking API change for `make contract-breaking`. Each entry needs `id`, `operation`, a reason and a `YYYY-MM-DD` date; `baukit` refuses the manifest otherwise.
- New `baukit check mutants`: every `exclude_re` and `exclude_globs` entry in a `.cargo/mutants.toml` needs a `# reason` comment, and their count fits `[mutants] max-excludes` in `baukit-check.toml`, which only goes down. A workspace without a cargo-mutants or Stryker config gets a note until the template adds one.
- New `baukit check snapshots`: fails on `.snap` files over 200 lines, unredacted ISO timestamps and UUIDs in them, `toMatchSnapshot()` in tests that render components, and Jest scripts without `--ci`. The mobile template runs Jest with `--ci`.
- `baukit new` adds `baukit-flags` to the backend and `@baukit/flags-core` to the web and mobile apps, and renders an empty `flags.toml`.
- `baukit check lints` treats a crate that names its workspace root in `package.workspace` as a member, even outside the workspace directory. Such a crate must set `[lints] workspace = true` and gets the workspace's lints.
- New `baukit models stale` lists, per TLA+ model and SMT check, the commits since its `Synced: <sha>` header line that touched a `Guards:` path or a file that emits the model's trace events. It is a report and exits 0; a sha missing from a shallow clone is named, not failed. `scripts/list-proofs.py --stale` prints the same report.
- `baukit check proofs` counts every bundled TLA+ module that declares its own state as one model, so a product can no longer fit several protocols under the model cap by keeping them in one directory. `baukit.toml` takes `[proofs.caps]` with `kani_harnesses`, `verus_twins`, `fuzz_targets`, `tla_models` and a `reason`, which a cap above its default requires.
- In baukit, `baukit check proofs` also requires a header with an `M-` or `S-` plan id, `Guards:` and `Mutant:` on every TLA+ model and SMT policy check, the same grammar `scripts/list-proofs.py --check` applies.
- New `baukit observe` with `alerts`, `query --template`, `runbook`, `trace` and `triage`. It sends only GET requests to Alertmanager, Prometheus, Loki and Tempo, runs the `triage` blocks of a runbook for an alert name or an Alertmanager webhook payload, redacts personal data and tokens from its output, and appends each query to an NDJSON evidence log. `--raw` works only on a terminal.
- New `baukit check runbooks` rule. It reports alerts without a runbook, runbooks without the five sections or a `triage` block, query blocks that do not parse, and triage blocks with a missing or repeated id, a bad `expect` or a placeholder outside `<service>`, `<environment>`, `<namespace>` and `<window>`. Its findings are notes in this release. `[observability]` and its packs take `runbooks` and `runbook-rules`.

## [0.42.0] - 2026-12-11

- `baukit check docs` flags a file outside `docs/plans/` whose name contains `plan` only when it has a checklist item, so a feature guide such as a weekly plan passes.
- The generated `deploy/gitops/base/helmrelease.yaml` exports traces to the platform's OTel Collector (`otel-collector.observability.svc.cluster.local:4317`) and allows egress to the `otel-collector` pods instead of `tempo`. The platform's Tempo now admits OTLP only from the collector, so existing products change both lines.
- The `backing/postgres-dedicated` component adds a headless metrics Service and a ServiceMonitor for the CNPG instances and admits the platform Prometheus on port 9187, so the platform's CNPG alerts and dashboard cover a dedicated cluster. Tenants cannot create PodMonitors, hence the Service.
- New `baukit architecture [--out FILE] [--check]` renders `docs/architecture.md` from `baukit.toml`, `data-inventory.toml`, `deploy/values.yaml`, the gitops NetworkPolicies, `backend/openapi.json` and `models/`: a context and a container view in Mermaid, data flows with their control, hosts, network policies, interfaces per OpenAPI tag and auth scheme, and the protocol models that cover each edge. A missing input renders as a stated gap. `[architecture.operator]` in `baukit.toml` names who runs the product. New products render the file, and the new `baukit check architecture` rule fails when it is missing or stale.
- `baukit compliance render` writes `c5-architecture.md` when the product has `docs/architecture.md`. It points the C5 criteria COS-03, COS-04, COS-06 and OIS-03 at that file. `baukit evidence` adds `docs/architecture.md` to the bundle as `controls/architecture.md`, and the starter threat model lists the trust zones of the container view.
- New products get the template-owned `make/baukit.mk` with an `architecture` target, and their `Makefile` includes it. Existing products add `include make/baukit.mk` once; see the upgrading guide.
- `baukit check model-traces` reads the `event:` and `model:` arguments of `trace_event!`, `protocol_event!` and `TraceRecord::new(` as tokens, including same-file `const` strings. It now also fails on an emitted event no `IsEvent` matches, and on an action of `Next` in `models/<Name>/<Name>.tla` that no trace-spec definition maps and that has no `\* trace: not observed (reason)` comment above it.
- Generated backends test that every documented route opens an `http.request` span, and with `--worker` that every job kind opens a `job` span.

- New products render the factory skills, `baukit-correct` and `baukit-docs` from `agent-skills/skills/` into `.claude/skills/` and `.agents/skills/` as template-owned files. A test fails when a rendered skill differs from its source, and another checks every skill's front matter, links, argument table and the `baukit` subcommands, flags and check rules it names.
- The `trace-build` rule has a test that a release build with always-on protocol span events and `BAUKIT_TRACE_VALIDATION=0` passes.
- New `baukit check patterns` rules `rust-raw-server`, `rust-raw-db`, `rust-raw-redis` and `rust-raw-net-client`. They fail on `axum::serve` outside baukit-runtime, `sqlx` queries or pool construction outside a Postgres adapter, the `redis` crate outside an adapter, and `TcpStream::connect`, `hyper` clients or `tonic` channels outside baukit-egress.
- Generated backends depend on `baukit-egress` and `url` in every flavor. The readiness probe (`--probe-readiness`) sends `GET /readyz` through a `GuardedClient` that reaches only the local operations port, instead of a raw `TcpStream`.
- The generated worker serves its operations listener with `baukit_runtime::serve_listener` instead of `axum::serve`.
- New `baukit check docs` rule for products. It fails on a doc under `docs/` that `docs/README.md` does not reach, an ADR outside the format or missing from `docs/adr/README.md`, a finished plan or a plan outside `docs/plans/`, an upgrade, adoption or audit tracker, a Linux or macOS home directory path, and, once `baukit.toml` sets `[release] live = true`, a `TODO(owner)` left in the threat model. Waivers go in `baukit-check.toml` under `[[docs.waivers]]` with a reason.
- `baukit.toml` takes `[release] live`, default `false`.
- New products render `docs/README.md` and `docs/adr/README.md`, and `baukit doctor` expects both. `docs/adr/0001-backend-boundaries.md` has the ADR sections.
- New products no longer render `docs/navigation-recipe.md`, `docs/resource-budgets.md`, `docs/fake-providers.md`, `docs/syncable-tables.md` or `docs/outbound-providers.md`. The guide pages `navigation.md`, `resource-budgets.md`, `integrations.md`, `data-and-sync.md` and `outbound-and-limits.md` hold that content, and the product's `docs/README.md` links them at the pinned tag.
- The strict gate takes `--only NAME[,NAME...]`, which runs the named steps and the steps they list as `after` through `scripts/gate.py`, with its locks, timings and result cache. A rerun of a failed step then counts for the next full or affected run on the same inputs. `--step NAME` run by hand prints that it neither reads nor stores the cache.
- `baukit doctor` validates `[quality.tiers] release_only` in strict products and fails a name that `scripts/quality-gate.sh --list-steps` does not print.
- `baukit doctor` requires `scripts/gate_timing.py` and `scripts/gate_timing.test.py` in strict products. The gate needs them to write `timings.json`, prefix lane log lines with the seconds since the step started and check `[quality.lane_budget_seconds]`.

## [0.41.1] - 2026-12-08

- `baukit check model-traces` counts a trace test that a crate declares as a `[[test]]` target outside its directory (`path = "../../tests/flows.rs"`), and that target's modules. It also counts a test in a crate that depends on the emitting crate, and one that writes traces through a helper such as `ModelTrace::to_dir(` instead of calling `TraceRun::new(` itself. Before, a workspace `tests/` layout reported "no test writes traces" even though its trace tests ran.

## [0.41.0] - 2026-12-07

- `baukit doctor` fails an `@baukit/*` pin to a packed tarball (`file:...tgz`) or a `link:` in `package.json` or `pnpm-workspace.yaml`, under every dependency source, and names the registry version to pin. A registry product's pins in `pnpm-workspace.yaml` are now checked too.
- `baukit new --into-existing --baukit-path` rewrites the `[dependencies.baukit]` table of the existing `baukit.toml` to the path source. Before, it kept `source = "registry"` while `backend/Cargo.toml` got path dependencies.
- `baukit check observability` no longer asks for a product dashboard or alert for an emitted catalog metric such as `db_pool_acquire_timeouts_total`. Baukit's own dashboards and alerts query every catalog metric, and a test keeps it so.
- `baukit check security` accepts `.merge(x)` in a bin crate when `x` calls a function of the same file whose tail expression is `rate_limited(..)`, `protect_routes(..)` or `baukit_ratelimit::layers(..)`. A merge through any other helper still fails.
- `baukit doctor`'s MCP wiring check accepts a helper that merges each router of a collection through `.merge(rate_limited(router, ..))` in a `for` loop or a `.fold`/`.for_each` closure, when the caller passes the MCP router in an array, `vec!` or local array binding, also through `.into_iter()` and `.chain(..)`. Before, it needed the literal `.merge(rate_limited(mcp`.
- `baukit check security-txt --update` says in its help that it renews every `security.txt`, the backend and web copies alike.
- `baukit new --dry-run` prints `add PATH` for each file the render would add to the destination and `differs PATH` for each existing file that differs, and writes nothing. With `--into-existing --dir .` it shows what an upgrade would touch in a product that diverged from the template, where a real re-render reports hundreds of conflicts and writes back files the product removed.
- The strict gate's `images` step with a path-source baukit copies each `[backend.image] build_inputs` source into the build context. Before, the context held only `backend/`, the baukit checkout and `limits.json`, and a Dockerfile `COPY` of another input failed.
- New backend products require serde_json 1.0.157, which fixes RUSTSEC-2026-0649 and RUSTSEC-2026-0650.
- New mobile products exclude `expo-env.d.ts` in `mobile/tsconfig.json`. The file loads `expo/types`, whose react-native-web style props make a `TextStyle` no longer fit a `Pressable` `style` under `exactOptionalPropertyTypes`. The typed routes in `.expo/types` stay. Existing products add `"exclude": ["expo-env.d.ts"]`.
- New web and mobile products' `knip.json` skip `*.test-support.*` files in production mode, so a module only tests use, such as a conformance copy of a backend rule, can stay. Existing products add `"!**/*.test-support.*!"` to `project` in each `knip.json` and rename such modules.
- `baukit doctor` no longer requires `web/src/api.ts`. It checks that some file in `web/src` passes `traceparentProvider: telemetry.traceparentProvider` to the API runtime. Point `[doctor.sources] web_api` at the file to check only that one.
- New mobile products have a generated Maestro flow that opens every static screen, and new web products a Playwright spec that opens every static page. `baukit doctor` requires the spec.
- New products with a web or mobile client run knip, which fails on unused exports and import cycles. Strict products also fail on new code clones. The steps are `ts-unused` and `ts-duplicates`.
- `baukit doctor` no longer requires `web/src/limits.ts`, and requires `mobile/src/limits.ts` only in products without auth.
- `baukit check suppressions` reports an ESLint rule level on a line below the rule name, as prettier formats long options.
- `baukit doctor` requires the `maestro-lint` and `native-lint` steps in the gate of a strict mobile product.
- `baukit generate openapi-client` writes `@generated` as the first line of each client.
- New web and mobile products are formatted with prettier. The strict gate checks it in its `ts-format` step, other products in CI.

## [0.40.0] - 2026-12-06

- Breaking for products: the generated `HTTPRoute`s attach to listener `api` or `web` of the product Gateway `traefik/<product>-testing` or `traefik/<product>-production`. Each overlay patches the Gateway name. The platform must create both Gateways with `components/product-gateway`; replace an existing `edge.yaml` and overlay by hand.
- Breaking for products: `baukit new` and `baukit generate gitops` write one Gateway API `HTTPRoute` per Service to `deploy/gitops/base/edge.yaml`, with no `IngressRoute` and no Middleware. `generate gitops` never overwrites an existing `edge.yaml`, so replace it by hand.
- `baukit policy check` evaluates a product that ships an HTTPRoute, and its policies may list Gateway API kinds the render lacks.

## [0.39.0] - 2026-12-05

- Breaking for products: new `baukit check` rule `proofs`. It fails a Kani harness without a `Bounds:`, `Guards:` and `Mutant:` header, a header that no longer matches the code, a harness that does not call the function it guards, a Verus twin without an equivalence proof, and harnesses no script or workflow runs. A product may have at most 8 Kani harnesses, 2 Verus twins, 6 fuzz targets and 2 TLA+ models, and no setting raises that.
- Strict backends get a `kani` gate step, one example harness (K-01 on `pull_limit`) and `.github/workflows/nightly.yml` with longer Kani and fuzz runs. The step only exists when a crate has `cfg(kani)` code, and installs the pinned Kani into `.tools/` on first use.
- New agent skill `baukit-critical-proofs`. The threat model table in new products has a "Proved by" column.
- Breaking for products: `baukit check observability` fails a metric that no dashboard panel and no alert uses (OB-L13). Alerts now count, and a recording rule counts only when a dashboard or an alert uses its result. The rule reads metric names from constants and fails a name it cannot resolve. It also fails a repository that emits metrics without an `[observability]` table. `baukit check operability` reads constants too, so `ob-metric-allowlist` can report metrics it used to miss.
- New mobile products have typed routes. `pnpm run typecheck` generates them first and fails a link to a missing screen. Web and mobile products pass sign-in return paths through a route guard.

## [0.38.0] - 2026-12-04

- `[gitops] released_by = "external"` in `baukit.toml` marks a product that another repository releases. The template then leaves out `deploy/gitops`, the release and promote workflows, their scripts and tests, and the CI lines that run those tests, so `baukit check template-files` no longer requires them. `baukit generate gitops` fails with the key set, and the strict gate's `deploy-values` step accepts a product without baukit-app overlays. Without the key nothing changes.
- `data-inventory.toml` columns take `class = "confidential-prototype"`. Their table then needs `read_audit`, which names the backend code that loads the column as `baukit_audit::Confidential<...>`. `baukit check data-inventory` fails without it and on an unknown class.
- The control matrix lists the VDA ISA 6 (TISAX) chapters with their ISO 27001 controls.
- `GET /me/export` in products with auth writes a `data_exported` audit entry.
- New products mount their secrets as files (`config.secretDelivery: files` in `deploy/values.yaml` and `deploy/gitops/base/helmrelease.yaml`), so `baukit policy check` reports no `disallow-secrets-in-env` finding for them.
- `baukit check data-inventory` also checks the iOS privacy manifest wiring in `mobile/app.config.ts`, Apple's required-reason API codes and the account deletion URL of an app with accounts. Auth flavors now pass the manifest to Expo; they left it out before. The new guide page `docs/guide/store-readiness.md` lists what Apple and Google ask for.
- `compliance/controls.toml` takes `[[crypto]]` entries: one per use of cryptography, with its algorithm, the calling file, a post-quantum rating (`resistant`, `hybrid` or `vulnerable`) and a plan. `baukit check compliance` fails on a missing file, an unknown control, a repeated name or an unknown rating. The baukit catalog lists twelve uses; token verification, suite tickets, data subject receipts and image signing are rated `vulnerable` with a migration plan.
- New `docs/compliance/c5-customer-criteria.md` answers the 60 BSI C5:2026 complementary customer criteria with the baukit controls that cover them and the operator's share.
- New contract templates in `docs/compliance/contracts/`: a GDPR Art. 28 data processing agreement with the generated TOM document as annex, a DORA Art. 28 to 30 exit and audit-rights annex and a HIPAA business associate agreement, with marked product and customer fields.
- New `baukit evidence --release TAG` writes `baukit-evidence-TAG.tar` with the release's SBOMs, VEX and provenance (GitHub release assets and `--attestations` directories), the gate's `timings.txt`, JSON policy reports, the signed restore drill records and the control matrix, plus a `manifest.json` with each file's SHA-256. cosign signs the archive with the product key and verifies the signature. A missing category fails unless `--allow-missing` names it, and a restore drill record without a valid signature always fails.
- `baukit evidence --release TAG` refuses to run when the tag is missing from the checkout or HEAD is not the commit it points to.
- Products generated with `--auth` serve `GET /me/export`, a data portability export in the baukit data subject export format version 1, with a test that validates it against the schema. The data inventory points the account tables at that route.
- The web template's `qa-axe` Playwright spec runs axe with the WCAG 2.2 level A and AA tags and fails on any violation in them, whatever its impact. It used to fail only on serious and critical ones. Products with auth also scan the delete-profile page (`/?page=delete-profile`), so the browser gate covers every page the template ships. Fix any new moderate or minor finding in your own pages, or the e2e run fails.
- Products with a web or mobile client get `docs/accessibility-statement.md`: the fields a product fills in for the statement BFSG section 14 and the European Accessibility Act require, a German and an English statement with `TODO(owner)` markers, and the generated checks that back the assessment.

## [0.37.0] - 2026-12-03

- Breaking for products: the `ob-adapter-span` and `ob-service-span` rules of `baukit check` require `err(level = "warn")` where they required `err`, and fail on bare `err` and `err(level = "error")`. Replace `err` with `err(level = "warn")` in each `#[tracing::instrument(...)]` they report. The level may be written `"warn"`, `"WARN"`, `Level::WARN` or `tracing::Level::WARN`. Inner spans then log the error at WARN and the HTTP response writes the one ERROR line per failed request.
- `baukit doctor` finds an MCP router mounted through a module path. A function returning `baukit_mcp::router(...)` now counts as merged when its caller names it as `compose::mcp::router`, `crate::...`, `self::...` or `super::...`, reaches it through a `use` item (grouped items and `as` renames included), or passes the result to a helper that merges it. A product that mounted MCP this way used to fail with "router merge". An unmerged router, or one merged inside another wrapper, still fails. A glob import that could reach the router is named in the failure, since doctor does not follow globs.
- `baukit check security` and `baukit doctor` share one rule for the rate limiter: `rate_limited(` and `protect_routes(` count under any path, such as `crate::rate_limits::rate_limited(`, and through `use` renames. `security` used to flag such merges in a `-bin` crate.
- Auth templates generate the server-side consent store from `baukit-data-subject` with migration 0019, `/me/consents` routes, Global Privacy Control handling, web and mobile client calls, data-inventory rows and threat-model rows A-07 and A-08.
- `baukit.toml` takes `[continuity] rto` and `rpo`, the recovery objectives of the product database, as durations such as `"4h"` and `"15m"`. `baukit new` writes those defaults for a product with a backend, and the new `baukit check` rule `continuity` fails a backend product without a valid `[continuity]` table. The backend template adds `docs/runbooks/disaster-recovery.md`: failure cases, who declares, failover, a restore from the CNPG backup into a new cluster, verification and how to record the achieved RTO and RPO.
- The control catalog adds BK-17, recovery objectives and disaster recovery, mapped to ISO 22301:2019, SOC 2 A1.2 and A1.3, BSI C5:2020 BCM-02 to BCM-04, BSIG section 30 and ISO/IEC 27001:2022 5.29, 5.30 and 8.14.
- `baukit check` reads ignore files only from the product root down. A product generated under a gitignored directory of another repository, such as baukit's `.generated-fixture/`, used to list no files at all, which showed up as a false `security-txt` finding. A `.gitignore` in a directory above a product outside any repository no longer hides its files either.
- `baukit check operability` runs OB-L8 to OB-L12. `ob-raw-fetch` fails a global `fetch` in TypeScript outside the transport packages. `ob-domain-tracing` fails a `tracing` dependency in a `*-domain` crate or `baukit-core`. `ob-log-debug-field`, `ob-log-never-field`, `ob-ts-debug-field` and `ob-ts-never-field` keep the debug-only fields of `lint/log-fields.toml` at `debug` on the server and inside `buildDebugAttributes` on the client, and keep IP addresses, user agents and device ids out of logs and telemetry.
- The web template's `csp/check-build.ts` writes to `process.stdout` and `process.stderr`, since `no-console` is now an error.
- `check-metric-names.py --runbooks DIR` requires a `runbook_url` that resolves to a file in the repository on every alert, and `--require-used` fails an allowlist metric that no dashboard or alert uses (OB-L11). It also lints product `rules/`. The product quality gate passes both flags.
- `baukit check template-files` renders the template-owned files when the product's `template_version` equals the CLI's. A rendered file missing on disk, or a tracked file that differs from the render, is an error, so a product that never copied a new owned file or kept a stale copy fails. `--update` refuses to record such a file: it keeps the old row and names the file. Products on an older template version keep the old comparison against recorded hashes.
- `baukit check template-files` treats a line as a template version pin only when its text depends on the template version. It renders the owned files at a second version and compares. A template literal equal to the release version, such as `version = "0.37.0"` in the `Cargo.lock` fixture of `scripts/osv-resolved-lock.test.py`, used to turn every `version = "..."` line of that file into a stale pin finding in every product on 0.37.0.
- New `baukit compliance render` writes the Article 32 TOM document with German headings, a SOC 2 and ISO/IEC 27001:2022 control matrix, an ASVS 5.0 level 2 checklist and the OSCAL component definition. A product's `compliance/controls.toml` without a `[catalog]` table adds its controls to the baukit catalog. Clauses no control maps to show as open. With a `data-inventory.toml` it also writes the record of processing, the subprocessor list, the Play Data safety answers, `PrivacyInfo.xcprivacy` and `mobile/privacy-manifest.json`.
- New `baukit check` rule `data-inventory` reads the migrations and fails on an unclassified or stale column, a migration statement it does not follow, a personal table without erasure or export coverage, an unlisted egress destination and a stale mobile privacy manifest.
- New `baukit compliance inventory init` writes an unclassified `data-inventory.toml` from the migrations and never overwrites one.
- The control catalog maps controls to ISO/IEC 27001:2022 Annex A and SOC 2. Control ids may use any upper-case prefix, so products can add `APP-01`.
- Products with auth depend on the new `baukit-audit` crate and wire its PostgreSQL adapter into erasure and the browser session exchange. The auth template adds `0018_baukit_audit.sql`, and the worker runs the daily `audit.maintenance` job next to `retention.purge`. New platform products get `backend/migrations/0020_platform.sql`; existing products keep the path recorded in `baukit.toml`.
- `ob-loop-heartbeat` (OB-L5) passes a loop that checks a deadline: an `assert!` or `ensure!` whose condition names `elapsed()`, `Instant::now()` or a deadline, or an `if` on such a condition that breaks, returns, bails or panics. A loop that only records or logs `elapsed()` still fails. The rule also skips `fake-*`, `*-fake` and `fakes` directories.

## [0.36.1] - 2026-12-02

- `ob-loop-heartbeat` (OB-L5) no longer flags a loop that also awaits an event source (`.recv()`, a stream or websocket `.next()`, `.changed()`, `.accept()`, `.read(..)`, `.notified()`, `.join_next()`), so per-game actors and websocket sessions with a ping tick pass. It also passes bounded waits: a loop inside `timeout(..)`, a loop that breaks or returns with a result, and a `while` on a deadline, attempt counter or awaited state. `try_recv`, `recv_async` and `recv_timeout` count as events; `.changed()` on a shutdown or stop watch does not. It skips `*-load`, `load`, `xtask`, `tools`, `test-support` and `*-cli` directories.
- `baukit check policy` handles product deploy layouts. An umbrella `deploy/Chart.yaml` renders baukit-app from the values under its dependency's alias. Top-level `deploy/values.yaml` keys of a `deploy/<key>-chart/` directory or of `[policy] sibling-values` in `baukit-check.toml` stay out of the baukit-app render, while any other unknown key still fails the schema. A gitops overlay that renders no baukit-app HelmRelease gets a note instead of an error (FX-8).
- New `baukit policy check --resources FILE` checks a dump of live objects, a YAML stream or a `kubectl get -o yaml` List, one namespace at a time (FX-9).

## [0.36.0] - 2026-12-01

- New `baukit models trace --collect DIR` merges every process's trace files by `seq`, then `clock`, splits them per model and entity, and runs `models/trace-check.sh` on the parts.
- New `baukit check` rule `trace-build` fails a Dockerfile or GitHub workflow that sets `BAUKIT_TRACE_VALIDATION`.
- The backend Dockerfile takes `BAUKIT_TRACE_VALIDATION=1` to build the new bin feature `trace-validation`. Worker products without auth get a compose `trace` profile with an api, two workers `w1` and `w2`, and a shared `traces` volume. `[worker] worker_id` sets a fixed worker id.
- The auth and worker templates add `0017_baukit_jobs_trace_seq.sql`, so new platform products get `backend/migrations/0018_platform.sql`. Existing products keep the path recorded in `baukit.toml`.

- Generated backends call the five baukit-test operability helpers from `tests/conformance.rs`. A worker product without the platform now gets `baukit-egress` in its workspace dependencies, for the outbound call in the job trace test.
- The `postgres-dedicated` gitops component's CNPG Cluster sets `ephemeralVolumesSizeLimit` (shm 64Mi, temporaryData 256Mi) and ephemeral-storage requests and limits, and its ObjectStore sidecar sets ephemeral-storage too, so tenant namespaces admit it under `require-emptydir-sizelimit` and `require-ephemeral-storage`.

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

- The auth and worker templates add `0016_baukit_jobs_trace_context.sql`, so new platform products get `backend/migrations/0017_platform.sql`. Existing products keep the path recorded in `baukit.toml`.

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

- Breaking: `baukit check lints` requires 14 more clippy lints at `warn` in `[workspace.lints.clippy]`: `redundant_clone`, `implicit_clone`, `assigning_clones`, `cloned_instead_of_copied`, `str_to_string`, `clone_on_ref_ptr`, `unnecessary_to_owned`, `needless_pass_by_ref_mut`, `large_types_passed_by_value`, `trivially_copy_pass_by_ref`, `ref_option`, `unnecessary_box_returns`, `rc_buffer` and `rc_mutex`. The backend template sets all of them.
- Breaking: `baukit check patterns` fails on `Clone::clone(&x)` (`rust-clone-call`), `Rc<RefCell<_>>` (`rust-rc-refcell`) and `Box::leak` (`rust-box-leak`) in production code. It also fails on `rust-dyn-port`, `rust-async-trait` and `rust-boxed-future`, which reject `Arc<dyn Port>`, `#[async_trait]` and boxed futures outside `Dyn*` bridge traits. `rust-dyn-port` skips method signatures in trait impls, because a foreign trait fixes those.
- `baukit doctor` checks `[quality.admission]` in `baukit.toml`: an unknown key, a negative number, a `band` of 1 or more or a `poll_seconds` of 0 fails. Strict products must carry `scripts/gate_admission.py` and `scripts/gate_admission.test.py`.
- `baukit check template-files` fails when a tracked file carries a template version pin, such as `cached_baukit_checkout v0.32.0` in `scripts/quality-gate.sh`, that differs from `template_version` in `baukit.toml`. It reports file:line with both versions, and `--update` does not silence it.
- `scripts/fuzz.sh` reads per-target seconds from `rust/fuzz/budgets.txt` (`<target> <seconds>` lines). The PR and full gate run `media_grant_verify`, `sync_hlc`, `webhook_verify`, `idp_delete_url`, `jwt_verify`, `session_cookie` and `oauth_state_parse` for 20 s and every other target for 30 s, down from a flat 60 s. Their coverage stopped growing between 4.9 s and 35 s of a 61 s run. A seconds argument or `BAUKIT_FUZZ_SECONDS` still applies to every target, so the nightly 1800 s run is unchanged. A budget line for a target that does not exist fails the run with exit 2.
- Strict products get `backend/fuzz/budgets.txt`. The template's `fuzz` step runs a target for its line there, else 30 s, unless `BAUKIT_FUZZ_SECONDS` is set.

## [0.33.0] - 2026-11-28

- Generated product config types (`ProductConfig`, `AuthConfig`, `AuthProvider`, `BrowserSessionSettings`, `WorkerProductConfig`, `PlatformHubConfig`) derive `Serialize` for the `baukit-config` default layer. Secret fields are `#[serde(skip_serializing)]`.
- New products get `docs/threat-model.md`, a starter threat model with data classes, trust boundaries and threat rows for the capabilities the product has. Each pre-filled row names the generated test or check that covers it, and the rows the product must fill say `TODO(owner)`. `baukit doctor` expects the file in every product and accepts a `[doctor] waive` entry for it.
- The `security` rule's merge finding names all three wrappers it accepts: `rate_limited(`, `protect_routes(` and `baukit_ratelimit::layers(`. Before, the message named only the first two.

## [0.32.0] - 2026-11-27

- New platform products get `backend/migrations/0016_platform.sql`, after the template migrations that now run through `0015`. The old number collided with `0013_baukit_jobs_concurrency_key.sql`. Existing products keep the path recorded in `baukit.toml`.
- Strict products get `scripts/gate_results.py`, the gate's result cache, and `[quality.cache] never` in `baukit.toml`. `baukit doctor` requires `scripts/gate_results.py` and its test, and fails when `quality.cache.never` names a step the gate does not have.
- `baukit check` skips `vendor/` directories again inside a git work tree, so vendored upstream crates no longer trip `file-size`, `suppressions` and the other product rules. The `security` rule reads only CORS origin keys (`allowedOrigins`, `cors_allowed_origins`, `CORS__ALLOWED_ORIGINS`, `publicApiOrigin`), skips OpenAPI and JSON-schema documents, judges each element of a JSON-array or comma-separated value, resolves `${VAR:-default}` to its default and accepts `http://` for `localhost`, `127.0.0.1` and `[::1]` in local config, compose files, `e2e/` and `.github/workflows/`. Helm values, gitops environments and non-local `config/*.toml` must not list a loopback origin. A merge wrapped in `baukit_ratelimit::layers(` counts as rate limited. Code under `e2e/` and in `*-test-support` crates counts as test code for the `axum::serve` check.
- `baukit doctor` accepts an MCP router merged as `.merge(rate_limited(mcp_router(..), ..))` or `.merge(protect_routes(x, ..)?)` or `.merge(baukit_ratelimit::layers(x, ..))`, the shape `baukit check security` asks for, so products no longer need a separate binding to satisfy both.

## [0.31.0] - 2026-11-26

- New `baukit check security` rule. It fails when an `axum::serve` call lacks `into_make_service_with_connect_info`, a router is merged without `rate_limited` or `protect_routes`, an ops service is not `ClusterIP`, or a CORS origin is `null` or plain `http` outside local config.
- `baukit check` lists files through git inside a work tree, so a force-added file under an ignored directory is still checked.
- `baukit generate release-age-excludes` skips `fixtures/` and `vendor/` directories, as `scripts/repo-lint.sh` does, so a test fixture's pnpm workspace no longer gets a block.

- Generated OIDC products set `auth.authorized_parties` in `config/local.toml` to the realm's web, mobile and local client IDs, so access tokens from other clients fail even when they carry the backend audience.

## [0.30.6] - 2026-11-26

- Generated `scripts/repo-lint.sh` scans every `Cargo.lock` outside `fixtures/` and `vendor/` directories with osv-scanner, not only `backend/Cargo.lock`, and runs `cargo deny check` on each workspace beside one, with its own `deny.toml` or else `backend/deny.toml`. `deny` exits 1 when any workspace fails. New products get `scripts/repo-lint.test.py`, which `baukit doctor` now requires, run by the `generated-scripts` CI job and the strict `scripts-tests` step. Existing products copy both files, add the test to CI and run `baukit check template-files --update`; the product `CHANGELOG.md` has the full steps.
- `baukit.toml` accepts `[quality.creator_resources]`, which maps a resource name to the lanes or steps that hold it as creators: together with other creators, never with `[quality.shared_resources]` holders or exclusive holders. `baukit doctor` checks it like `[quality.resources]` and `[quality.shared_resources]`: the resource name must start with a lowercase letter and hold only lowercase letters, digits and `-`, and every member must be a lane or step of `scripts/quality-gate.sh --list-steps`. Older CLIs ignore the key without a warning, and so do older `scripts/gate.py` copies, which then lock nothing for those steps. Add the key in the same change that re-pins the product and copies the template's `scripts/gate.py` and `scripts/gate_locks.py`.

- `baukit generate release-age-excludes` prints a block for every directory that holds a `pnpm-workspace.yaml` (or a `pnpm-lock.yaml` next to a `package.json`): the product root, top-level directories and nested ones such as `web/e2e/`. It skips `node_modules`, `target` and hidden directories. The root block is labelled `# pnpm-workspace.yaml`. Each block collects the `@baukit/*` pins of the workspace's own `package.json` and of every member package its `packages:` globs name. Before, it read only top-level directories and only their own `package.json`, so heldengang and redemut (root workspaces) and hebkit's `web/e2e/` got no entries, and schlauzug's `packages/` block missed the pins in `packages/game-client` and `packages/theme-core`.

## [0.30.5] - 2026-11-26

- `baukit generate release-age-excludes` prints a block for every top-level directory that holds a `package.json` next to a `pnpm-workspace.yaml` or `pnpm-lock.yaml`, sorted by name. It read only `mobile/` and `web/`, so the `@baukit/*` pins of a browser extension in `extension/` got no entries.

## [0.30.4] - 2026-11-25

- The CLI build script watches `typescript/pnpm-lock.yaml` instead of the whole `typescript/packages` tree, so a `pnpm install` no longer rebuilds the CLI.

- `baukit generate release-age-excludes` prints, per pnpm app, the `minimumReleaseAgeExclude` entries a fresh `@baukit/*` re-pin needs: every pinned `@baukit/*` package plus every `@baukit/*` package those depend on, at the pinned version. Listing only the pinned packages failed `pnpm install --lockfile-only` with `ERR_PNPM_NO_MATURE_MATCHING_VERSION` on the transitive ones. The baukit-upgrade skill uses it.

- `baukit doctor` prints a warning note, not a failure, for each line of `mobile/scripts/qa/local.sh` that pins a QA port to a fixed default of templates before 0.30.3 (15432, 16379, 18080, 19090, 18081) when the product's derived default differs. The note names the variable and the derived port.

- `baukit doctor` prints a warning note when a product with `mobile/src/app-scheme.ts` builds suite links from the fixed scheme (`<app>://suite`, `<app>:///suite` or `createSuiteNativeIntentValidator('<app>')` in non-test sources under `mobile/src` or `mobile/app`). The dev variant registers `<app>-dev`, so such a return opens the plain app.

- `baukit.toml` accepts `[auth] mobile_client_id` and `[auth] mobile_redirect_path`. Rendering and `baukit doctor` reject values outside letters, digits, `.`, `_`, `-` (and `/` between path segments).

- `baukit doctor` no longer fails with a bare `No such file or directory` when another gate lane rewrites build output during its walks. The walks skip Gradle and Xcode `build/` directories, `.expo`, `.qa`, `.quality-gate`, `.ci-gate`, `.gradle`, `.cxx`, `.turbo`, `__pycache__` and `maestro-debug*`, treat an entry deleted mid-walk as gone, and every read or listing error names its path.

## [0.30.3] - 2026-11-24

## [0.30.2] - 2026-11-24

- Generated mobile products pass the device count to the `qa_maestro_flows` hook as its second argument.
- Generated mobile products with auth start Chrome on each emulator before the first Maestro flow and in the quick-boot snapshot, which removes the Custom Tab input dispatch ANR at high host load.
- Generated mobile products wait for the host load per core to drop below `BAUKIT_QA_ANDROID_MAX_LOAD_PER_CORE` before they start local emulators.
- Generated mobile products run single-device Maestro flows with `--host localhost --port <adb port>`, which skips Maestro 2.8.0's scan of every device on the shared adb server; only the multi-device sharded run still scans.
- Extra Android AVDs copy the base AVD's quick-boot snapshot on the first start instead of cold-booting one after another.
- The mobile template has `dev` and `lab` build variants behind `APP_VARIANT`, with their own package suffix, name, scheme, icon badge, version code, API URL and lab realm sign-in. The lab's DNS name comes from `BAUKIT_LAB_DOMAIN`. Unset, the generated config is unchanged. `src/sign-in/lab.*` renders only for Clerk and WorkOS products, next to the local adapter.
- Generated auth products with mobile allow the dev variant's `<app>-dev://oauth` redirect in `keycloak/realm-policy.json`, `keycloak/realm.json` and `keycloak/reconcile.json`. Products adopting the variants add the same three entries.

## [0.30.1] - 2026-11-24

- The doctor failure for a gate without a `deploy-values` step also says that a product overriding `list_steps` in `scripts/quality-gate.local.sh` adds the step line there.
- Generated mobile products retry a Maestro run once when a foreign emulator on the shared adb server goes offline while Maestro 2.8.0 lists every device.
- Strict gates gain `require_node_modules` so product steps that run Node code name the missing install step.
- Generated mobile products lease Android emulators from a pruefstand broker when `BAUKIT_QA_DEVICE_BROKER` is set, and the strict gate skips its emulator core reserve then. The `pruefstand` CLI must be on `PATH`.
- The strict gate's `deploy-values` step runs under `uv`, in the product's locked project when it has `pyproject.toml` and `uv.lock`, otherwise with a pinned PyYAML.
- `baukit doctor` applies the `deploy-values` glob rule only to a strict product or one whose gate defines a `deploy-values` step. A gate without the step gets one failure that names `step_deploy_values` in `templates/common/__strict__/scripts/quality-gate.sh` to copy, instead of a failure per glob it cannot satisfy.
- `baukit doctor` fails when `deploy/gitops/base/chart-source.yaml` sets a `ref.tag` other than `v<template_version>`, or none, and names the file. Three products re-pinned to 0.30.0 kept `v0.28.7`, so Flux rendered them with the old chart while doctor and `check template-files` passed. Products without that file skip the check.
- `baukit check template-files --update` stops tracking `scripts/tests/test_<name>.py` when the product owns `scripts/<name>.py` (the script exists but is not tracked) and notes it. A template change to the test, such as a new Keycloak environment class in `test_keycloak_policy.py`, otherwise broke a product whose `keycloak_policy.py` had diverged.

- `postgres/initdb/10-owner.sql` hands `current_database()` to `app` instead of the product's default database name, so e2e and QA compose stacks with another `POSTGRES_DB` can mount it too.

- `mobile/scripts/qa/android-env.sh` relaunches an emulator once when its process exits before boot, logs `exited before boot; relaunching it once` and keeps the first log as `android-emulator*.log.crashed`. Android emulator 37.3.10 sometimes segfaults right after start; a boot timeout and a second early exit still fail the step.

- The mobile QA quick-boot snapshot name no longer includes the template version. It hashes the system image, the AVD's `hw.*` settings, the GPU mode, the emulator features and `snapshot_schema` in `mobile/scripts/qa/android-env.sh`, which a release bumps only when the saved state changes, so a re-pin no longer cold boots the AVD. Saving a snapshot removes every other baukit snapshot of that AVD except ones a running emulator loaded; it no longer keeps the newest older one.

## [0.30.0] - 2026-11-23

- Breaking: this is a minor release because generated backends now migrate as a non-superuser owner, and existing products must adopt the template change. Copy `postgres/initdb/10-owner.sql` and its mount on the `postgres` service in `compose.yaml`, switch local database URLs to `app:app`, and move the Postgres tests to `PostgresMigrationOwner` with `owner_connection_url()`, as the product changelog describes.
- Generated backends migrate as a non-superuser owner everywhere. `compose.yaml` mounts `postgres/initdb/10-owner.sql`, which creates `app` (no superuser, `CREATEDB`, `REPLICATION` or `BYPASSRLS`) and makes it the database owner; the API, `make migrate`, the mobile QA services and `platform/.env.example` connect as `app:app`. The generated Postgres tests call `baukit_test::start_postgres_with_owner_migrations` and connect with `owner_connection_url()`, so a migration that needs a superuser fails in `make test`.

- `[postgres] owner_create_role = true` in `baukit.toml` gives the owner `CREATEROLE` in the local initdb script, the generated tests and, through `ALTER ROLE app CREATEROLE` in `postInitApplicationSQL`, the `app` role of the dedicated CNPG cluster in `deploy/gitops/{testing,production}/backing/postgres-dedicated`. CNPG runs that SQL only at initdb, so an existing cluster needs the statement once by hand as the superuser. `baukit doctor` fails when the flag is set and an overlay under `deploy/gitops` does not list `backing/postgres-dedicated`, since shared Postgres keeps tenant owners without `CREATEROLE`. `deploy/gitops/README.md` lists the migration rules that go with it: create roles in a migration, `GRANT r TO CURRENT_USER` (or `SET createrole_self_grant = 'set, inherit'`) before `SET ROLE r` or `OWNER TO r`, and `GRANT CREATE ON SCHEMA public TO r` before handing `r` objects.

## [0.29.0] - 2026-11-23

- Breaking: this is a minor release because of the new doctor check below. A backend product whose `[quality.affected]` already has a glob matching `deploy/gitops/base/helmrelease.yaml`, such as `"deploy/**" = []`, fails `baukit doctor` until that glob selects `deploy-values` or `fast`. Copy the `deploy-values` step from the template as the product changelog describes, and set `"deploy/**" = ["deploy-values"]`.
- `baukit doctor` skips `backend/fuzz/Cargo.lock` in the registry pin check while git ignores it and does not track it. The fuzz step copies `backend/Cargo.lock` over that file before every run, so a stale copy from an earlier run no longer fails doctor. A tracked copy still fails, and so does every other ignored lockfile, such as an ignored `backend/Cargo.lock`, because local builds resolve against it.
- New backend products map `"deploy/**"` to the new `deploy-values` gate step in `[quality.affected]`. `baukit doctor` fails when a `quality.affected` glob matches `deploy/gitops` in a backend product without selecting `deploy-values` or the `fast` lane, and accepts `deploy-values` as a token.

## [0.28.8] - 2026-11-22

## [0.28.7] - 2026-11-22

- Generated `deploy/gitops` overlays pick Postgres and Redis per environment. Each overlay has `components: []` and `backing/postgres-dedicated`, `backing/redis-shared` and `backing/redis-dedicated` next to it; listing one is the whole switch. The dedicated Postgres component adds a CNPG `Cluster`, a Barman Cloud `ObjectStore`, a daily `ScheduledBackup` and their NetworkPolicy, with `prune: disabled` on the Cluster. The app reads `<APP>__DATABASE__URL` and `<APP>__RATE_LIMIT__REDIS_URL` in every mode. The default output still runs shared Postgres and no Redis; the base HelmRelease now sets `backing.postgres.mode: shared` instead of its own postgres-client label and egress rule, and the rendered pods and effective egress are the same.

- `[gitops]` in `baukit.toml` takes an optional `lab_registry`, such as `registry.lab.example.com/owner`. With it set, `scripts/release.sh` still pushes and signs each image in `registry`, then copies it with its signature by digest to `lab_registry` with `cosign copy`, logging in with the `LAB_REGISTRY_USER` variable and `LAB_REGISTRY_TOKEN` secret. The `deploy/gitops` overlays pull from the lab registry and drop the GHCR pull Secret and `imagePullSecrets`. Without it, the output is unchanged.

## [0.28.6] - 2026-11-22

## [0.28.5] - 2026-11-22

- `baukit new` generates `deploy/gitops/{base,testing,production}` for backend products: a HelmRelease of the baukit chart, an IngressRoute with a headers Middleware, SOPS placeholders for the runtime and pull Secrets, and image pins in `release.yaml`. Hosts, image registry, identity URL and realm come from the new `[gitops]` table in `baukit.toml` (`domain`, `registry`, optional `identity_url` and `realm`), which new backend products get with placeholder values. Unsafe characters in those fields fail generation.
- Backend products get `.github/workflows/release.yml` and `promote.yml` with `scripts/release.sh`, `scripts/promote.sh`, `scripts/image-signing.sh`, `scripts/gitops-git.sh` and `scripts/gitops-pins.py`, lifted from leitbild's release flow.
- New `baukit generate gitops` adds those overlays, workflows and scripts to an existing backend product from its `baukit.toml`. It writes only missing files and lists every existing file that differs from the template as kept.
- Every generated Linux job reads `runs-on` from the repository variable `BAUKIT_RUNS_ON`, and the strict gate job from `BAUKIT_GATE_RUNS_ON`, with `ubuntu-latest` as fallback.

## [0.28.4] - 2026-11-19

- New `baukit check fuzz-lockfile` rule fails when a strict product tracks `backend/fuzz/Cargo.lock` in git.
- Generated `osv-scanner.toml` no longer ignores GHSA-fc5q-39xc-vjpf (picomatch ReDoS); osv.dev withdrew it on 2026-11-18.
- `baukit doctor` validates `[gate.worker-caps]` in `baukit.toml`: every key must be a worker variable the strict gate sets, and every cap a positive integer.

## [0.28.3] - 2026-11-19

## [0.28.2] - 2026-11-18

## [0.28.1] - 2026-11-18

- Generated MCP realms declare the `kc-admin-api` client scope. A realm import with its own `clientScopes` array otherwise drops that built-in scope from imported clients, and Keycloak 26.8.2 answers the backend's Admin REST API calls with 401.

## [0.28.0] - 2026-11-17

- Generated `osv-scanner.toml` ignores GHSA-fc5q-39xc-vjpf (picomatch ReDoS) for web and mobile products until 2027-02-15. Every picomatch release through 4.0.7, the latest, is affected, and only build and test tooling reaches it. The ignore for GHSA-gcqx-w48m-w2h4 (deepmerge) is gone because GitHub withdrew the advisory.
- BREAKING: baukit and generated backends use jiff 1.0 instead of chrono. Every public baukit type that held a chrono value now holds the jiff type below, with no compatibility shim. JSON stays RFC 3339 and OpenAPI stays `date-time` or `date`. jiff prints the fewest fractional second digits needed (`.5Z`, not `.500Z`). Generated backends depend on `jiff` and, for SQLx binds in tests, `jiff-sqlx`. SQLx 0.9 has no jiff feature, so bind with `jiff_sqlx::ToSqlx::to_sqlx` and decode into `jiff_sqlx::Timestamp` or `jiff_sqlx::Date`, then call `to_jiff()`. `backend/deny.toml` ignores RUSTSEC-2026-0543 only in the MCP flavor, where rmcp compiles chrono through schemars. `osv-scanner.toml` keeps the ignore for every backend because `backend/Cargo.lock` still lists chrono as serde_with's optional dependency through testcontainers.

  | chrono | jiff |
  |---|---|
  | `DateTime<Utc>` | `jiff::Timestamp` |
  | `NaiveDate` | `jiff::civil::Date` |
  | `TimeDelta` / `chrono::Duration` | `jiff::SignedDuration` |
  | `Utc::now()` | `Timestamp::now()` |
  | `TimeDelta::days(n)` | `SignedDuration::from_hours(24 * n)` |
  | `dt.timestamp()` / `timestamp_millis()` | `ts.as_second()` / `as_millisecond()` |
  | `DateTime::from_timestamp(s, 0)` (Option) | `Timestamp::from_second(s)` (Result) |
  | `dt.date_naive()` | `ts.to_zoned_datetime(TimeZone::UTC).date()` |
  | `checked_add_signed` (Option) | `checked_add` (Result) |
  | `a.signed_duration_since(b)` | `a.duration_since(b)` |
  | `delta.to_std()` | `std::time::Duration::try_from(delta)` |
  | `dt.to_rfc3339()` | `ts.display_with_offset(Offset::UTC).to_string()` keeps `+00:00`; `ts.to_string()` prints `Z` |
- Fixture prebuilds (`native-android-gate`, `generated-fixture-gate.sh`, `mcp-remote-fixture.sh`) run `scripts/build-fixture-ts-packages.sh`, which builds the packages in `scripts/fixture-ts-packages.txt` with their workspace dependencies. The old hand-written lists missed `@baukit/preferences-core`, so a standalone `--step native-android` failed in Gradle on a missing `dist`.
- Mobile QA: saving a quick-boot snapshot now deletes the qcow2 snapshot tags of pruned snapshots through the saving emulator's console (`emu avd snapshot delete`). Pruning used to delete only `snapshots/<name>`, so every tag and its VM state stayed in the AVD's overlays: the shared `baukit-native-qa` AVD had 32 tags, a 9.5 GB userdata overlay and a 2.3 GB cache overlay that each `-read-only` launch copies into the emulator temp directory. Existing overlays keep their size, and freed clusters are reused.

## [0.27.4] - 2026-11-17

- Generated backends ignore RUSTSEC-2026-0543 (chrono unmaintained, no fix) in `osv-scanner.toml` until 2027-02-15 and in `backend/deny.toml`, like baukit itself. The jiff migration is RF30 in docs/platform-hardening-plan.md.
- Mobile QA: `android-adb.py --wait-for-stop` takes the emulator pid and waits for that qemu process to exit. qemu closes its console port about 0.3 s after `emu kill` but keeps running for up to 20 s while it shuts down, still holding the AVD's files, so the cold-snapshot path in `android-env.sh` could relaunch emulators on images the saving emulator still held. `android-env.sh` passes the pid when it stops an emulator and after saving a quick-boot snapshot.

## [0.27.3] - 2026-11-17

## [0.27.2] - 2026-11-17

## [0.27.1] - 2026-11-17

## [0.27.0] - 2026-11-17

## [0.26.7] - 2026-11-17

## [0.26.6] - 2026-11-17

## [0.26.5] - 2026-11-17

## [0.26.4] - 2026-11-16

## [0.26.3] - 2026-11-16

## [0.26.2] - 2026-11-16

## [0.26.1] - 2026-11-16

## [0.26.0] - 2026-11-16

## [0.25.2] - 2026-11-13

## [0.25.1] - 2026-11-13

- `baukit check template-files --update` adds rows for template-owned files the manifest lacks when the product holds them byte-identical to the current render, so a template that gains a file (0.25.0's `scripts/gate_locks.py`) is tracked after an upgrade. Owned files that differ get a `template-owned but diverged, not tracked` note and stay untracked.
- `baukit doctor` checks step names in `[quality.resources]`, `[quality.shared_resources]`, `[quality.affected]` and `quality.light` against `scripts/quality-gate.sh --list-steps` for the standard profile too. Before, a standard-profile product could not map its own steps. A failing step listing stays an error only for the strict profile.

## [0.25.0] - 2026-11-13

## [0.24.0] - 2026-11-12

## [0.23.0] - 2026-11-12

- `baukit check suppressions` flags a nested ruff config (`ruff.toml`, `.ruff.toml`, `pyproject.toml` with `[tool.ruff]`) that selects fewer rules than the root config, or ignores rules the root enforces. Configs that `extend` the root pass.
- An unused `# noqa` (ruff RUF100) is a `suppressions` finding with file and line, and is not counted. Fix with `ruff check --extend-select RUF100 --fix`. A `per-file-ignores` entry that ignores `RUF100` is a finding, since it hides dead comments from the check. `ruff` must be on `PATH` when a `.py` file has a `# noqa`. `templates/` is skipped in the baukit checkout. baukit's own `noqa` max drops from 5 to 4: the dead `N802` and `S603` comments are removed, and the two template `S603` sites, `scripts/process_runner.py` and `deploy/platform/local-git-http.py` remain. baukit's root `ruff.toml` no longer ignores `E501`, `S603`, `S607`, `PLR2004` or `PLR0913`.
- `baukit check suppressions` flags a `.gitleaks.toml` allowlist (`[[allowlists]]`, `[allowlist]`, rule allowlists) with a pattern or unanchored `regexes` entry and no `paths` or `commits`. Exact-value regexes (`^value$`) pass.

## [0.22.0] - 2026-11-11

## [0.21.0] - 2026-11-10

## [0.20.0] - 2026-11-10

- The `noqa` budget in baukit's own `baukit-check.toml` is 5: two `N802` overrides in `deploy/platform/local-git-http.py` and three `S603` sites in the `process_runner.py` helpers and `android-adb.py`. Generated products get `noqa = 1` (`2` with a mobile app).

- `baukit doctor` expects `scripts/osv-resolved-lock.py` and its test in every product. They come with the template.

- `baukit check` notes and skips a `Cargo.toml` that does not parse, such as a test fixture, instead of aborting the whole run. `--update` help now lists the `template-files` hash rewrite.

- `baukit check patterns` has three new rules and a wider one. `rust-sql-format` also flags `format!` strings that hold SQL fragments (predicates, `ORDER BY`, text with `$1`) and not just statements that start with a keyword. `rust-sql-splice` flags `replacen`, `split_once`, `rsplit_once` and `find` on a `" WHERE "` text. `ts-lying-type-predicate` flags `(v): v is T => isRecord(v)`. `ts-response-cast` flags `response.json() as T` and `responseBody as T`.

- Doctor accepts an `expo start --web` script on any declared browser port (`ports.web`, `ports.web_preview`, `ports.metro` or `ports.web_extra`). A script with no `--port` flag still needs `ports.web`, and an undeclared port fails with the accepted ports listed.
- Doctor follows `compilerOptions.paths` from the nearest `tsconfig.json` (comments and trailing commas allowed) when it traces the mobile sign-in screen and product identity constants, so `@/...` imports count as wired. Bare package imports stay unfollowed.

## [0.19.2] - 2026-11-08

- `baukit check suppressions` rejects bulk suppression: an `eslint-suppressions.json` file, `eslint --suppress-all`, `--suppress-rule`, `--prune-suppressions` or `--suppressions-location` in a `package.json`, clippy `-A`/`--allow`/`--cap-lints` in gate scripts (`*.sh`, `*.yml`, `Makefile`, `justfile`), a lint set to `allow` in a Cargo `[lints]` or `[workspace.lints]` table, and `-A`/`--cap-lints` in `.cargo/config.toml` rustflags.
- It also budgets and requires reasons for `@ts-expect-error` (`-- reason`), `prettier-ignore` (a comment on the line above), Python `# noqa: CODE -- reason`, `# type: ignore[code]  # reason` and `# nosec -- reason`, and `# shellcheck disable=` (`# reason` after it or a comment above). `@ts-ignore` is always a finding. Each form has its own `[suppressions.max]` key, and generated products start every key at 0.
- It also counts Go `//nolint` (new `nolint` key, `//nolint:linter // reason`) and `// #nosec -- reason`, `<!-- prettier-ignore -->` in Markdown, MDX, HTML, Vue and Svelte, and `shellcheck disable=` and clippy allow flags in extensionless shell scripts found by their `#!` line. It rejects golangci configs that disable linters, exclude findings or source paths, or report only new issues. It also rejects eslint configs outside `@baukit/eslint-config` that set rules to `off`/`warn`/`0`/`1` or ignore anything but generated and build output.
- The generated web e2e lint config keeps `no-undef` and `no-unnecessary-condition` on and gives specs the browser globals instead.

## [0.19.1] - 2026-11-08

## [0.19.0] - 2026-11-07

## [0.18.3] - 2026-11-07

- `baukit new` writes `"mobile/.maestro/**" = ["mobile", "android-build", "android-e2e"]` into a strict mobile product's `quality.affected` table.

## [0.18.2] - 2026-11-06

- Doctor rejects `BAUKIT_QA_BUILD` in `mobile/.env.example` and `mobile/.env`, and no longer expects the API port in `mobile/app.config.ts`.
- Doctor accepts a product port variable nested in `${BAUKIT_QA_KEYCLOAK_PORT:-...}` when its default is the declared port, and an Expo web build (`expo-router` in `web/package.json`) no longer needs `web/src/api.ts`, the Vite auth files (`web/src/auth.ts`, `auth.test.ts`, `local-data.ts`, `persistence-lifecycle.ts`) or the web auth SDK. It expects the mobile auth SDK in `web/package.json` instead.
- Doctor accepts `baukit-doctor` as a gate step name.

## [0.18.1] - 2026-11-05

- Doctor accepts a QA Keycloak on `ports.keycloak` or `ports.keycloak_extra` as well as 18081, adds `ports.local_callback` (default 18890) for the realm's local PKCE callback, and checks a strict product's gate for every template step its capabilities need.

## [0.18.0] - 2026-11-05

## [0.17.1] - 2026-11-03

## [0.17.0] - 2026-11-02

## [0.16.0] - 2026-11-02

## [0.15.0] - 2026-11-02

## [0.14.1] - 2026-11-01

## [0.14.0] - 2026-11-01

- Breaking: `baukit doctor` no longer explains the retired MCP manifest shapes (`[mcp]` tables, TypeScript MCP selections) and the old MCP selection flags have no dedicated error. A manifest that still carries them fails to parse like any other unknown key. The stdio-to-remote MCP migration guide is gone; `docs/platform/remote-mcp.md` describes the current setup.

## [0.13.0] - 2026-10-31

## [0.12.2] - 2026-10-31

## [0.12.1] - 2026-10-31

- Generated mobile apps depend on `@baukit/purchases-core`, `@baukit/purchases-revenuecat` and `react-native-purchases` 10.14.0. `EXPO_PUBLIC_REVENUECAT_IOS_API_KEY`, `EXPO_PUBLIC_REVENUECAT_ANDROID_API_KEY` and `EXPO_PUBLIC_REVENUECAT_OFFERING_ID` reach `extra.revenueCat`. Without a key the app uses the no-op port. `AppShell` provides the purchase flow and resets it on sign-out. Doctor does not require the new dependencies in existing products.

## [0.12.0] - 2026-10-30

## [0.11.3] - 2026-10-28

## [0.11.2] - 2026-10-28

## [0.11.1] - 2026-10-24

- Document PAT verification, effective MCP scopes, owner mapping, and mixed
  PAT/OIDC policies in generated remote MCP guidance. Products already accepting
  PATs at `/mcp` must review grants that now permit matching MCP tools.

## [0.11.0] - 2026-10-22

- Correct platform client declarations for every auth mode and verify regeneration in standalone and OIDC web fixtures. Keep generated Helm values standalone-safe, allocate the next free platform migration for existing products, and schedule daily receipt purges through the durable worker when enabled.

- Add `new --backend --platform` for a PostgreSQL platform receiver, verified hub ticket source, free standalone entitlements, erasure cleanup, OpenAPI, deployment secret references and a daily receipt-purge hook. Doctor checks platform generation metadata and wiring. Existing flavors keep their generated bytes.
- CLI library callers constructing `NewOptions`, `Capabilities` or `Manifest` with struct literals must supply the new platform fields. This is a source-breaking change to the unpublished CLI library; existing CLI commands and product runtime APIs remain compatible.
- Generated OIDC REST verifiers apply `auth.authorized_parties` as an optional `azp` allowlist. OIDC and WorkOS defaults are empty; Clerk keeps its development origin default. MCP verification retains its separate resource audience.
- Generated mobile apps pin Expo 57.0.31 and expo-router 57.0.29 to match Expo dependency checks.
- Generated backend image builds use `scripts/docker.sh` to key Cargo target caches by checkout. Plain Compose retains the app-name default. Override either with `CARGO_TARGET_CACHE_PREFIX`.
- Include the forward active-job and pending-only deduplication migration in
  generated worker and authenticated backends as
  `0007_baukit_jobs_active_deduplication.sql`.

## [0.10.32] - 2026-10-21

## [0.10.31] - 2026-10-20

- Release the coordinated baukit 0.10.31 train.

## [0.10.30] - 2026-10-20

- Release the coordinated baukit 0.10.30 train.

## [0.10.29] - 2026-10-15

- Generated mobile apps pin Expo 57.0.30, expo-auth-session 57.0.16, expo-constants 57.0.22,
  expo-linking 57.0.13, expo-router 57.0.28 and @expo/metro-runtime 57.0.17.
- Generated auth mobile and web apps document and test explicit cleanup outcomes for erased profiles.

## [0.10.28] - 2026-10-14

## [0.10.27] - 2026-10-14

## [0.10.26] - 2026-10-13

## [0.10.25] - 2026-10-13

## [0.10.24] - 2026-10-13

- Generated mobile apps pin Expo 57.0.28, expo-auth-session 57.0.15, expo-crypto 57.0.4,
  expo-router 57.0.26 and jest-expo 57.0.6, so `expo install --check` passes again.
- Generated `scripts/qa/android-sdk.sh` skips `sdkmanager` license and install calls when every
  required SDK package already has a `package.xml`, so reruns work offline and no longer fail when
  the Android repository fetch stalls.
- Use a stock `pixel_6` AVD for generated Android QA and disable emulator audio.
  Replace older devices and AVDs with the old forced RAM, keyboard, and CPU settings.
  Set `BAUKIT_QA_AVD_CONFIG` to whitespace-separated `key=value` entries to opt in to custom settings.

- Accept loopback browser origins on declared `web`, `web_preview`, and `metro`
  ports, plus a new `[ports] web_extra = [8082, 19006]` list. The list requires
  `web` and rejects empty lists, duplicates, zero ports, and host collisions.
  Doctor lists all accepted ports when an origin fails. Vite's dev port, the
  stack Playwright default, and the PKCE redirect default still use `web`.
  Templates do not render `web_extra`.

## [0.10.23] - 2026-10-12

- Add host-only `[ports]` declarations for `web`, `web_preview`, and `metro`.
  Re-rendering reads ports from the destination manifest. Templates use declared
  Vite, Playwright, Keycloak web origins, and Expo ports. Doctor checks these
  references and rejects duplicate effective host ports. Undeclared dev ports
  retain the existing output and are not checked.

## [0.10.22] - 2026-10-12

- Add `[doctor].waive` entries with `path` and `reason` for products that cover an expected-file check another way. The reason should name where the product covers the check. Doctor reports waived missing files as notes and rejects blank reasons, stale, unknown and duplicate paths.

- The generated web e2e geometry helper drops a null check on `Locator.elementHandle()`, which never resolves to null and failed typed ESLint in products.

## [0.10.21] - 2026-10-12

## [0.10.20] - 2026-10-12

- `baukit doctor` skips Cargo manifests under `fixtures/` and `testdata/` when it discovers workspaces, matching the registry pin census, so a malformed test fixture no longer aborts the run.
- The generated web e2e geometry helpers read both rectangles in one browser call, so a layout shift between two reads cannot produce a false intersection or containment failure.
- Generate range policy entries with non-negative integer `minimum` and `maximum` bounds.
  Rust and TypeScript reject inverted bounds and bounds above JavaScript's safe integer limit.
- Generate `out_of_range` checks for backend, web, and mobile. HTTP errors carry the field,
  measured value, minimum, and maximum. Existing maximum checks also retain their measurements.
  Item name limit failures now return `text_too_long` instead of losing the reason in `validation_failed`.
- Include the shared resource-budget fixture in generated products so their limit tests use the
  same range and policy cases as the toolkit tests.

- The remote MCP guide tells product policies to pass `verified_identity().authenticated_at()` to erasure fence checks, so re-onboarded subjects can use MCP.

## [0.10.19] - 2026-10-11

- Generated backends pass verified login times through fence checks and profile creation. Add the re-onboarding migration and test a fresh profile after retained-identity erasure. Worker erasure calls use an explicit missing login time.

- Generated web and mobile apps use `ScopedPersistenceLifecycle.handleProfileErased()` for erasure cleanup. Data-contracts keeps the last partition context after token clearing closes storage and reports cleanup errors in the `profile-erased` blocked state.

- Generated authenticated apps key local partitions by the server profile ID from `/me` and erase them on `profile_erased`. Products keeping the identity account must use the new profile ID after re-onboarding and compare it before sync. A device that misses the expiry event retains its old partition on disk until the product cleans up unknown profiles. Data-contracts has no public API to enumerate or purge those partitions.

- Generated web and mobile apps clear sessions with reason `profile_erased` after a backend erasure response or a confirmed profile deletion. OIDC asks for fresh authentication on the next sign-in.

- The generated web QA Playwright config runs with `fullyParallel: true`. The stubbed specs share no state, so tests inside one file now spread across workers.

## [0.10.18] - 2026-10-11

## [0.10.17] - 2026-10-11

## [0.10.16] - 2026-10-11

- The generated web e2e helper `expectMinimumInteractiveTargetSize` measures all visible targets in one browser call instead of two round trips per target, so pages with many controls no longer exhaust the Playwright deadline on loaded machines. The assertions are unchanged.

## [0.10.15] - 2026-10-11

- Breaking: rename the generated Dockerfile build argument `CARGO_TARGET_CACHE_KEY` to `CARGO_TARGET_CACHE_PREFIX`, because BuildKit's SecretsUsedInArgOrEnv check flagged the old name. Rerun `baukit generate dockerfile` and rename the build arg in image build scripts.

## [0.10.14] - 2026-10-11

- Add `CARGO_TARGET_CACHE_KEY` to generated backend builders so checkouts can use separate Cargo target caches. Keep the current cache ids by default and share the registry cache.
- Products must rerun `baukit generate dockerfile` after upgrading, or `baukit generate dockerfile --check` fails. The built images do not change.
- Apply SectionPicker replacement options in the generated web and mobile navigate adapters.

## [0.10.13] - 2026-10-10

## [0.10.12] - 2026-10-10

- Skip `fixtures` and `testdata` trees when doctor checks Baukit registry pins. Malformed manifests elsewhere still fail the check.
- Add `backend.image.runtime_packages` for selected Debian slim stages. Allow empty package lists for stages with only CA certificates. Keep other stages distroless and use numeric nonroot ownership for writable directories.
- Add `backend.image.variants` for named Cargo feature builds with separate target caches and inherited runtime stages. Merge variant runtime packages with the base packages.

## [0.10.11] - 2026-10-10

## [0.10.10] - 2026-10-10

- End generated backend Dockerfiles with a single newline, so `git diff --check` passes.

## [0.10.9] - 2026-10-10

- Generate backend Dockerfiles from optional `[backend.image]` settings in `baukit.toml`. Add `baukit generate dockerfile` and `--check`. Doctor reports Dockerfile drift.
- Pin backend base images by digest and build with SQLx offline metadata.

## [0.10.8] - 2026-10-09

## [0.10.7] - 2026-10-09

## [0.10.6] - 2026-10-09

## [0.10.5] - 2026-10-08

- Scope backend product identity and OIDC admin realm checks to the backend Cargo workspace, including doctor path overrides.

## [0.10.4] - 2026-10-08

- Read every document in pnpm 12 lockfiles when checking Baukit registry pins.
- Scan MCP production code after test modules and exclude test module bodies.
- Generate exact Keycloak MCP audience mappers and callback URIs. Preserve callback order returned by Keycloak.
- Correct the MCP router argument list in the remote MCP guide.

## [0.10.3] - 2026-10-08

- Check every Baukit registry pin in Cargo manifests, Cargo lockfiles, package manifests and pnpm lockfiles. Report mismatches with their file paths.
- Check all product Cargo workspaces, including separate agent and fuzz workspaces.
- Pin Android checks to Temurin 25.0.4.1+1. Probe PostgreSQL health over TCP and launch Android QA through MainActivity.
- Grant native access to Android's Prefab tool in both Expo conformance builds. Preserve existing JVM options.

## [0.10.2] - 2026-10-08

## [0.10.1] - 2026-10-08

## [0.10.0] - 2026-10-08

- Follow merged conditional MCP router values and check deployment values under `application.mcp`.
- Follow returned MCP routers through one wrapper call and require its result to be merged.
- Cut and validate package and authentication template changelogs during release preparation.
- Check telemetry product identities when configuration comes from a shared loader.
- Generate one configuration loader for API, migration and worker commands, including MCP JSON-array environment values.

- Breaking: Generated MCP tool adapters receive request cancellation tokens and stop pending item reads when cancelled.
- Reconcile generated Keycloak client scopes, their default and optional bindings, and scope audience mappers through the Admin API.
- Follow MCP source modules and check router composition and configuration validation across backend crates. Accept chart-managed routes in disabled deployment values.
- Generate product MCP server identity and instructions, with explicit default tool annotations.
- Breaking: Generated native checks now require Java 25. Use Android command-line tools 23.0 downloads.
- Grant native access to Android's Prefab tool during generated native builds. Preserve existing JVM options.
- Cut chart release notes and validate CLI, crate, chart and template changelog cuts during release preparation.

## [0.9.0] - 2026-10-07

- Check MCP wiring across declared Cargo modules and accept explicit Doctor source paths.

- Register generated MCP services through `McpServices`.

- Cut CLI release notes during release preparation.
- Check tool, resource and prompt definitions in generated MCP drift tests. Let the tools-only example return schema-conforming errors.

- Generate OIDC, Clerk and WorkOS authentication for backend, web, mobile and MCP products. Doctor checks provider configuration and SDK wiring.

## [0.8.0] - 2026-10-07

- Include the command arguments in Android QA timeout errors.
- Supply localized web menu Close labels and the native navigation danger token in generated shells.
- Wire an explicit JWT-only authentication policy in generated remote MCP crates. Document introspection and product account policies.

- Breaking: `--mcp` now generates the Rust remote MCP server and requires `--backend --auth oidc`. Remove the TypeScript stdio template and transport and authentication selection flags. Existing MCP manifests and TypeScript servers receive a migration finding with `docs/migrations/mcp-stdio-to-remote.md`.

## Earlier releases

These entries were already present in v0.7.4.

- Add `--pwa` to generate a worker builder and dependency for the selected web host, including mobile-only products.
- Apply mobile top insets, select iOS Release builds, split OIDC storage by platform, and remove token-expiry waits from generated tests.

- Reject release preparation when the template changelog has uncut Unreleased entries or lacks the new release heading. Restore the missing 0.7.2 template heading from release history.

- Follow relative imports from mobile routes when checking sign-in wiring. Recognize multiline JSX tags. Bound traversal and stop import cycles.
- Scan tracked files and untracked files that Git does not ignore. Keep the filesystem scan outside Git, including when Git is not installed.

- Accept Redis URL environment fallbacks and detect MCP router and tool wiring by content. Use declared OpenAPI consumers instead of a fixed MCP schema path.

- Parse balanced parentheses and angle brackets in strict Markdown link targets.
- Stop Android QA setup before cleanup or service startup when the device probe fails or times out.

- Accept product limit validators that use shared measurements with their own bounds and reason codes.

- Follow mobile route re-exports when checking sign-in wiring. Accept reconciliation tests that exercise input validation or realm reconciliation.

- Resolve consumed `crate::PRODUCT` constants in library modules, including imported aliases. Keep binary crate identities separate.
- Accept Keycloak realm names that differ from the application name. Require the optional Python PKCE helper only when its path is declared.
- Confirm registry dependencies do not require a local Baukit path. Keep ambiguous realms and missing scoped mobile persistence as findings.

- Find backend, worker, OIDC and mobile auth wiring in declared Cargo packages and source files. Add doctor path overrides for custom layouts and discover moved Keycloak inputs.
- Respect analytics = "none" without requiring analytics files or analytics-core.
- Require a Redis URL only when backend source uses a Redis-backed feature.
- Scan consumed identities in declared crates, including short names such as sl-bin.
- Stop requiring the optional web Keycloak test helper dependency in doctor. Keep its browser runtime restriction.
- Confirm doctor accepts declared Redis ports and `/v1/me` identity checks. Confirm generated Jest types match Jest 29.
- Test pinned Android tools, AVD image changes, bounded ADB probes, and coverage output with an external Cargo target.
- Keep generated Expo dependency checks enabled for every package.

- Return mobile OIDC callbacks to the app root. Keep other native links unchanged.

- Use Chrome's Android first-run switch during OIDC QA setup.

- Localize generated navigation labels in English and German.
- Test generated Android QA setup for Chrome first-run preparation and emulator config keys with spaces.
- Add regression coverage for reordered nullable primitive unions and type arrays. The strict template calls the repository checker, which already compares union members by identity.
- Confirm published Rust crates allow compatible third-party updates. The dependency requirement check already rejects exact third-party pins and permits exact Baukit dependencies.

- Refresh all example lockfiles linked to local TypeScript packages during release preparation. Check them with frozen pnpm resolution in CI.

- Follow consumed product identities instead of requiring product.ts or a backend library PRODUCT constant. Accept product display slugs and shared config namespaces. Keep missing bindings and identity drift detectable.

- Cut release sections in the common generated changelog. Put shipped 0.7.0 and 0.6.0 entries in their dated sections and remove the superseded pnpm pin.

- Install the unpublished CLI from the matching Git release tag. Check install commands and update concrete tags during release preparation.

- Stop requiring template guidance filenames. Keep declared OpenAPI consumers required.

- Check explicit host and container port declarations independently. Keep offset defaults for undeclared ports and reject wrong Compose targets and loopback URLs.

- Let products set `capabilities.analytics = "none"` to omit the mobile PostHog adapter. Generated manifests default to `"posthog"`.

- Check that a root pnpm workspace includes each mobile and web app when it has no nested workspace.

- Install Corepack 0.36.0 before using pnpm in generated CI. Node 26 does not bundle Corepack.

- Refresh generated dependencies: pnpm 12.9.1, ESLint 10.12, Tokio 1.53.2, and UUID 1.27. Match mobile Jest types to Jest 29. Update GitHub Actions patch pins. Use Node 26.10 and matching Node types in generated CI.

- Use caret requirements for CLI and generated backend third-party Rust dependencies. Generated Baukit dependencies stay exact.

- Inject auth erasure dependencies in path and registry modes.
- Pin generated development databases to PostgreSQL `18.6-alpine`. Keep the
  volume at `/var/lib/postgresql` for the versioned data directory and document
  local volume recreation on major upgrades.
- Fixed doctor checks for custom literal ports, loopback compose mappings and PKCE check paths. Products with a port offset still get checks for stale literal defaults.
- Accepted root pnpm workspaces for web and mobile apps. Allowed `@baukit/auth-node` in web dev dependencies for Keycloak tests and rejected it in web runtime dependencies.
- Fixed snapshot regeneration from the repository root with `--manifest-path cli/Cargo.toml`.
