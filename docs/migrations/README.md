# Migration guides

Each guide covers one breaking or behaviour change and says what a product has to do. Read the ones for the
crates and packages your product uses.

## Upgrading 0.55.0 to 0.56.0

Follow [Upgrading](../guide/upgrading.md) for the pins, the CLI and the files that the template owns. Where a step says
to copy a file, `baukit check template-files --update` does it, unless you changed that file.

1. Products with a web app: run `baukit check web-image-inputs`. It lists the files outside `web/` that the web build
   reads and the web image does not copy. Add each path to `[web.image] extra_inputs` in `baukit.toml` and run
   `baukit generate dockerfile`.
2. Phone apps: replace each plain `Modal` dialog of your own with `Dialog` from `@baukit/a11y-core/native`. On iOS a
   `Modal` that opens beside another one never appears, and an outer `Modal` can stay on the screen when a nested one
   closes with it. Copy `mobile/src/permissions/page-dialog.tsx`. The README of the package has the rules for two
   dialogs.
3. Products with a bundled Keycloak: copy `scripts/test-keycloak-theme-patches.sh`, `scripts/keycloak-theme*.mjs`,
   `scripts/tests/keycloak_theme_product.test.mjs` and `scripts/playwright-pins.txt`, and delete
   `scripts/keycloak-theme-chromium.mjs`. If you changed an older copy of the runner, take the template's runner and
   move your own checks to `scripts/keycloak-theme.local.browser.mjs`, which it runs last. Print a line that starts
   with `PASS` for each check. Take the target `keycloak-theme-browser-test` from the template's `Makefile`, and
   remove `KEYCLOAK_BROWSER_RUNNER` from your scripts.
   - Strict products with a backend and OIDC sign-in: take over the step `keycloak-browser` in
     `scripts/quality-gate.sh` and its entries in `scripts/test-inventory.toml`. In `baukit.toml` add
     `release_only = ["keycloak-browser"]` under `[quality.tiers]`, and under `[quality.affected]` map
     `"keycloak/themes/**"`, `"scripts/keycloak-theme*"` and `"scripts/test-keycloak-theme-patches.sh"` to
     `["keycloak-browser"]`.
   - To run the step on another host, add `[gate.remote.keycloak-browser]` with `memory-gib = 6`.
4. Products with `web/`: copy `web/scripts/playwright-image.sh`, its test and `scripts/playwright-pins.txt` together.
5. Backends with jobs and account erasure: run `baukit check job-write-fence`. If it reports a handler, give the
   `WorkerRunner` `baukit_erasure::SystemWrites::new(handler)` in `bin/worker.rs`. A handler that you already run in
   `with_system_writes` needs no change.
6. Products with `@baukit/navigation`: while the profile avatar shows the initials, the accessible name of its button
   starts with them, for example `A, Profile` instead of `Profile`. With a picture or `renderAvatar` it stays
   `Profile`. Change the exact name in your tests and Maestro flows, and in `mobile/.maestro/navigation-back.json` and
   `web/e2e/navigation-back.json`. Then run `pnpm run back-flow` in `mobile/`.
7. Optional: phone apps using `android_engine = "apksim"`: copy `mobile/scripts/qa/apksim.Dockerfile` (pinned to
   `0.112.0`, which fixes characters above U+FFFF between the app and Expo modules) and rebuild the image with
   `bash mobile/scripts/qa/android-apksim-image.sh build`. Flows tagged `google-only` solely because of emoji or other
   characters above U+FFFF can drop that tag.

## Upgrading 0.54.0 to 0.55.0

Follow [Upgrading](../guide/upgrading.md) for the pins, the CLI and the files that the template owns. The steps below
name what changes in the files that your product owns. Where a step says to copy a file under `scripts/`,
`mobile/scripts/` or `.github/workflows/`, `baukit check template-files --update` does it, unless you changed that
file. To merge a changed file of your own, compare two renders as the
[next section](#upgrading-0530-to-0540) describes. Work on a branch and apply migrations before deploying new binaries.

1. Backends with browser sessions: apply `baukit-auth` `0011_baukit_auth_erased_sessions.sql` (template
   `0045_baukit_auth_erased_sessions.sql`) before the new binary serves. Without `baukit_auth_erased_sessions`, a
   refresh with an ended session fails with HTTP 503.
   - Platform products: keep your existing platform migration file and its path in `baukit.toml`. Only newly generated
     platform products use `0046_platform.sql`.
   - If your product already uses the number 0045, give the file your next free number. This is the case for every
     platform product generated with 0.54.0, which has `0045_platform.sql`. sqlx refuses two migrations with one
     version. Then correct the file name in `docs/threat-model.md` and in your own docs.
2. Backends with browser sessions: call `erase_profile_browser_sessions` instead of `erase_subject_browser_sessions`
   in `ProductErasure`, and keep `erase_subject_browser_sessions` for "sign out everywhere". Run `baukit_auth::purges`
   and copy the `baukit_auth_erased_sessions` entry from `templates/common/data-inventory.toml` into your
   `data-inventory.toml`. In your `docs/threat-model.md`, add the asset row "Cookies of erased sessions" and take over
   row A-04 from `templates/common/docs/threat-model.md`.
3. Platform operators using `deploy/platform`: apply `cluster-baseline` before `postgres-cluster` and
   `netpol-ipset-check`. Without the `platform-batch` PriorityClass, Kubernetes rejects their pods. If your overlay
   defines its own CronJobs or patches the PriorityClass of these two, set `priorityClassName: platform-batch`,
   including in manifests that their scripts apply. On a node without 1 GiB of free memory requests, the monthly
   restore test now waits and fails instead of evicting a pod; free memory and run it by hand with
   `kubectl -n postgres create job --from=cronjob/postgres-restore-test restore-test-manual`.
4. Web and mobile apps with a custom `ScopedPersistenceRegistryStore`: switch to
   `KeyValueScopedPersistenceRegistryStore` (its `RegistryItemStorage` requires `delete`), or add
   `withLock: (op) => withWebLock(KEY, op)`. If you pass a custom storage object to
   `WebStorageScopedPersistenceRegistryStore`, add `removeItem` to it.
5. Web and mobile apps using `ScopedPersistenceLifecycle`: handle the three new blocked reasons `registry-damaged`
   (replaces `identity-mismatch` for an unparseable registry), `unfinished-erasure-failed` and
   `account-erasure-failed`. Offer a retry for `unfinished-erasure-failed`.
6. Web apps using `@baukit/auth-web`: upgrade `@baukit/auth-web` and connect `onOtherProfileErased` before the first
   render so a browser that missed an account deletion removes its local data at the next start.
7. Web apps and mobile web builds with sign-in: forward hidden sign-in failures to telemetry. In a web app, copy
   `web/src/sign-in-failure.test.ts` and `web/src/sign-in/failure.test.ts`, add `subscribeFailure` to `SignInPort` in
   `web/src/sign-in/port.ts`, merge `web/src/sign-in/provider-client.ts`, and call `authClient.subscribeFailure` in
   `web/src/api.ts`. In a mobile web build without a separate web app, copy `mobile/src/sign-in/browser-client.ts` and
   `mobile/src/sign-in/browser-client-failure.test.ts`. If you map every `OidcErrorCode` in a `Record`, add
   `invalid_logout_response`.
8. Mobile apps with sign-in: copy `port.ts`, `qa-bootstrap.ts` and `qa-bootstrap.test.ts` from `mobile/src/sign-in/`.
   `SignInClient` now requires the key `subscribeFailure`. A wrapper of your own passes on `base.subscribeFailure`,
   and a typed fake may set it to `undefined`.
9. Mobile apps with Clerk: give the fake of `useClerk` in `mobile/src/sign-in/production.test.tsx` a session with a
   user, `session: { user: { id: 'user_clerk' }, getToken }`. The native client reads the account from the session.
10. Products with a Keycloak realm file: copy `scripts/keycloak_policy.py`. If the file has `userProfile`, set the realm
    attribute `userProfileEnabled` to `"true"`. Without it, keycloak-config-cli never applied the profile, so compare
    the profile with the realm before you turn it on.
11. Web apps with browser sessions: error reports can show new names such as `OidcError token_exchange_failed 400` or
    `OidcError refresh_failed 403 not_json`. A test server that answers a refresh or a sign-out with 401 should send the
    API error body with the code `session_expired` or `profile_erased`. Otherwise the app reports the 401 as a failure.
12. Strict products with a phone app: the new gate step `native-unit` runs the JVM unit tests of your Expo modules. Add
    `testImplementation 'junit:junit:4.13.2'` to the `build.gradle` of each module with tests, and remove a step of your
    own for them from `scripts/quality-gate.local.sh`. Tests that never ran in the gate run now, so expect old failures.
    If you changed `scripts/quality-gate.sh`, take over the `native-unit` line of the step table, `module_test_files`
    and `step_native_unit`. Copy `scripts/gate_counts.py`, `scripts/gate_remote.py`,
    `mobile/scripts/qa/build-android.sh` and `mobile/scripts/qa/module-tests.init.gradle`.
13. Web and mobile apps: in each `pnpm-workspace.yaml` remove `peerDependencyRules` and add
    `'eslint-plugin-jsx-a11y>eslint:peer': '10'` and `'eslint-plugin-react-native-a11y>eslint:peer': '10'` under
    `overrides`. Then run `corepack pnpm install --lockfile-only`. No package version changes.
14. Backends with TimescaleDB: if `baukit check security` reports a policy, give the table an owner that may log in, or
    remove the policy and add its job with `add_job` as a role that may. Never revoke `USAGE` on
    `_timescaledb_internal` from the app login, every query of it would fail. The GitOps README has the details.
15. Products with a phone app: copy `scripts/ci-java.sh` and replace each `actions/setup-java` step, with
    `run: bash scripts/ci-java.sh` in `.github/workflows/ci.yml` and `run: bash ../scripts/ci-java.sh` in
    `.github/workflows/native.yml`. The script knows only Linux x86_64 on GitHub's runners and stops elsewhere.
16. Mobile apps, and web apps with a `PreferenceController` of their own: in `mobile/src/app-preference-state.ts`, pass
    `runtime.savedPreferences` to `lastUsed.write`, and copy `savedPreferences` from `mobile/src/app-preferences.ts`.
    Without it, the start page keeps the colors of a change that was never saved. A `PreferenceController` of your own
    must implement `getStoredValues`.
17. Web and mobile apps with sign-in: copy the `error` property of the permission list from
    `src/permissions/access-fields.tsx`, so that "Choose at least one permission" goes away after a choice.
18. Phone apps that also run in the browser: copy `mobile/src/screen-marker.tsx` and its test, and take over
    `useDeviceScheme` from `mobile/src/theme.ts` with its use in `mobile/src/app-shell.tsx`. Replace your own calls of
    `useColorScheme()` with it. In a browser, `useColorScheme()` can miss a change between dark and light, also when
    another component renders between the change and the next frame.
19. Backends with sign-in: take over the `schema` attributes and the schema types from `credentials.rs` and
    `selectable.rs` of the API crate, then run `make openapi` and `make openapi-client` and commit the results. The
    document now states limits that the server already checked. Clients read `writeLimitPerDay` and `spendLimitPerDay`
    as int64. The document asks for UUIDs with hyphens in `ids`, and the server still takes the other forms.
    `make contract-breaking` can list the new limits as breaking changes. A live product waives them with
    [`breaking_waivers`](../guide/manifest.md).
20. Web apps with a backend and sign-in: commit `generated/openapi.d.ts`, run `baukit generate dockerfile` and commit
    `web/Dockerfile` and `web/Dockerfile.dockerignore`. The web image now copies the API types. `baukit doctor` and the
    gate step `baukit-doctor` report an old `web/Dockerfile`, and `baukit check` does not. To get typed answers
    in your tests, copy `web/src/permissions/test-api.ts`, `web/src/activity/test-feed.ts`, `web/e2e/qa-permissions.ts`
    and the tests that use them. In a phone app, copy `permissions-api.ts` and `activity-api.ts` from
    `mobile/src/test/` with their tests.
21. Optional: web and mobile apps whose store names derive from the subject can set `repairDamagedRegistry` to rebuild
    a damaged registry. Custom registry stores also need `setAside` and should add the optional `dropAside` so the
    damaged copy is removed on the next account deletion or `purgeSignedOutPartitions` run.
22. Optional: web and mobile apps using `ScopedPersistenceLifecycle` can set `deleteDamagedStore` and offer
    `replaceDamaged` to recover from a damaged store. Check `state.error` first, because a failed migration or a newer
    database version also counts as damaged.
23. Optional: web apps with a custom `Dexie` subclass can call `classifyDexieOpenFailure` in the catch of `open()` to
    report a full disk on WebKit as `storage_quota_exceeded`, and wrap `.upgrade()` callbacks that add a unique index
    in `reportIndexFailure`. Apps using `openDexieStore` get this without changes.
24. Optional: apps adopting the offline request queue from `@baukit/sync-client/requests` must install the optional
    peer dependencies `@baukit/api-runtime` and `@baukit/data-contracts`, use `countUnsentRequests` in
    `countUnsentChanges`, and keep `repeatForMs` below the server's receipt retention window. See
    [Offline requests](../guide/offline-requests.md).
25. Optional: mobile apps using `@baukit/a11y-core/native` that want pages to follow a growing text field can replace
    `<ScrollView {...keyboardAwareScrollProps}>` with `<KeyboardAwareScrollView>`, wrap the field and its button in
    `<KeyboardGroup>`, and remove custom scroll-to-field code. Give a multiline field its text as `value`, because on
    iOS an empty field without `value` never grows.
26. Optional: backends tracing transactions that take several sync revisions can call `SyncTrace::commit_writes` with
    one `RevisionWrite` per revision. Backends whose pull merges more than two tables can call
    `check_pull_conformance_with` or `assert_pull_conformance_with` with `PullConformanceOptions`.
27. Optional: web and mobile apps with sign-in can list the stores of an account with `accountStores` in `local-data.ts`
    instead of writing `resetUserScopedState` and `erase` by hand. Keep `forgetErasureRequest` after `erase`.
28. Optional: backends that need to know who may use the product in which hub organization can use
    `baukit_suite::platform::member_copy` with the feature `member-copy`, see the
    [guide](../platform/member-copy.md). Copy `014_platform_member_copy.sql` into a forward migration, after those of
    baukit-jobs and baukit-erasure. Register `MemberJobs` and `member_sweep()` in the worker, call `erase` in
    `ProductErasure::erase`, and share one rate limit store between all processes. With `only_local_accounts`, call
    `read_person` after every sign-in that creates an account. `baukit check` reports a product that has the tables but
    not the sweep. The alert `BaukitMemberCopyBehind` comes with the shared rules.
29. Optional: phone apps with a font of their own can set it once in `mobile/src/text-faces.ts`. Copy that file, `font`
    in `createTheme`, `navigationFont` and the `fonts` of `createNavigationTheme` from `mobile/src/theme.ts`, and
    `navigationTypography` from `mobile/src/navigation-shell.tsx`. Then replace each `fontWeight` in a text style with
    `...theme.font.semibold` or `...theme.font.bold`, and add `...theme.font.regular` to the others. The tests
    `*-fonts.test.tsx` name each text that still has the system font, or a weight of 700 or more. With that weight
    Android draws a loaded font as the system font.

## Upgrading 0.53.0 to 0.54.0

Follow [Upgrading](../guide/upgrading.md) for the pins, the CLI and the files that the template owns. The steps below
name what changes in the files that your product owns. Work on a branch and in this order: migrations, backend,
generated files, web and mobile. The backend compiles again only after steps 2 to 9.

Most changes are in code that your product started from. Let Git merge them instead of copying whole files:

- Render your product twice into empty folders, with the CLI of your old version and with the CLI of 0.54.0. Use the
  flags that you used for your product.
- For each file that differs between the two renders, run
  `git merge-file <your file> <old render> <new render>`. Copy the files that are only in the new render.
- Resolve the conflicts, then check your own routes in `backend/crates/<app>-api/src/access.rs`. A rule that ends in
  `_CHOSEN` needs a filter in the handler. Step 4 says why.

Without the CLI of your old version, compare the new render with your own files by hand.

1. Backends with sign-in, jobs or activity feeds: apply the new SQL migrations before deploying the new binaries, in
   this order. Copy the crate migrations you use into your product's `backend/migrations/` under your next free
   numbers, and add the owner foreign-key migrations from `templates/backend/__auth__/backend/migrations/`.
   - Daily write and spend limits: `baukit-auth` `0008_baukit_auth_credential_limits.sql` (template
     `0036_baukit_auth_credential_limits.sql`), followed by template `0037_credential_usage_owner.sql`.
   - Job lease claim counter: `baukit-jobs` `0011_baukit_jobs_claims.sql` (template `0039_baukit_jobs_claims.sql`).
     Existing rows start at `0`. A rolling update is safe while each process uses a unique `worker_id` (the default).
     If you set a fixed `worker_id`, stop old workers before starting new ones.
   - Pending actions and activity decisions: `baukit-auth` `0009_baukit_auth_pending_actions.sql` (template
     `0040_baukit_auth_pending_actions.sql`), followed by template `0041_pending_actions_owner.sql`, then `baukit-audit`
     `0003_baukit_activity_decisions.sql` (template `0042_baukit_activity_decisions.sql`).
     Its check starts `NOT VALID` and holds for every new row.
   - Audit archive tables: `baukit-audit` `0004_baukit_audit_archive.sql` (template
     `0043_baukit_audit_archive.sql`). Apply it also if you do not archive, because it validates the check of
     `0003_baukit_activity_decisions.sql` for the old rows. Keep it in a file of its own, after that one. Copy the
     template's file, not the crate's: it also revokes `INSERT, UPDATE, DELETE` on the five archive tables from the
     app login. Add the five statements on `baukit_audit_archive*` tables from the template to `REFUSED` in
     `backend/tests/app_role.rs`, which checks that.
   - Chosen objects: `baukit-auth` `0010_baukit_auth_chosen_objects.sql` (template
     `0044_baukit_auth_chosen_objects.sql`).
   - Platform products: keep your existing platform migration file and its path in `baukit.toml`. Only newly generated
     platform products use `0045_platform.sql`.
   - If your product already uses a template number, give the file your next free number and keep the order of this
     list. Then correct the file names in `docs/threat-model.md` and in your own docs.
   - Without an activity feed: skip `0003_baukit_activity_decisions.sql`, and delete the statement
     `ALTER TABLE baukit_activity_entries VALIDATE CONSTRAINT ...` from your copy of `0004_baukit_audit_archive.sql`
     before you apply it. It fails without that table, and nothing else in the file needs the feed.
   - The files create tables and grant nothing. The template's app login gets its rights from the default privileges
     in `0031_app_role_grants.sql`, which hold only for tables of the role that ran that file. If another role owns
     your tables, or you grant each table by hand, add the grants for the new tables to your copies.
2. Backends using `baukit-erasure`, `baukit-suite` or `baukit-data-subject`: wrap every write outside a request in a
   write fence. `begin_fenced_write`, `try_begin_fenced_write` and `PostgresConsentStore::record` now fail with
   `ErasureError::NoWriteFence` outside `with_write_fence` and `with_system_writes`.
   - Search for `begin_write`, `begin_fenced_write`, repository writes and consent writes in jobs, seeds and tests.
     Wrap them in `with_system_writes` (or `sessions::system_writes` in generated backend tests). Each spawned task
     needs its own scope. Never wrap a session route; mount it inside `account_layers`.
   - In the worker, wrap the handler that your `WorkerRunner` gets, so its `handle` runs in `with_system_writes`. The
     backend compiles without it, and then every job that writes fails at run time. Do the same in seeds and command
     line tools. From 0.56.0 on, `SystemWrites::new(handler)` is that wrapper and `baukit check job-write-fence`
     reports a worker without it.
   - Replace `PostgresEntitlementCache::new(pool).with_erasure_fence(erasures)` with
     `PostgresEntitlementCache::new(pool, erasures)`. In a product without sign-in, replace
     `PostgresEntitlementCache::new(pool)` with `PostgresEntitlementCache::without_accounts(pool)`. Use that one too in
     a process without the erasure hash key, such as a worker, if it stores entitlements only for subjects that no
     erasure fences, such as organizations.
   - If you mount `PostgresSuite::router`, open `with_write_fence` in the middleware that inserts `SuiteUser`.
   - In your own `SuiteLinkStore` implementation, add `begin_system_transaction`.
   - Run your test suite: a missing write fence now returns HTTP 500 on the first write.
3. Backends using `baukit-jobs` or `baukit-suite`: update job and delivery lease fields to use the claim counter.
   - Rename `JobLease.attempt` to `claim`, `LeaseRow.attempts` to `claims`, and `DeliveryLease.attempt` to `claim`.
   - `JobLease::new(job_id, worker_id, claim)` now takes a `u64`. Prefer `JobLease::of(&job, worker_id)`.
   - Code that constructs a `Job` struct literal must set `claims`.
   - In your own `JobStore` implementation, increment `claims` on every claim, keep it on release and requeue, and
     compare it in every write under a lease.
   - Add `claims` to the `job_outbox` entry in `data-inventory.toml` as operational data.
   - A test that stops at an older migration and then runs job code fails with `column "claims" does not exist`. Apply
     `0011_baukit_jobs_claims.sql` in it before the first job call.
   - The runner now cancels the attempt's `JobCancellation` when a handler returns an error or defers. Do not tie
     spawned work that must outlive a failed or deferred attempt to that token.
4. Backends with API tokens or OAuth client grants: add daily write and spend limits, pending actions and chosen
   objects to your code and data inventory.
   - In `access.rs`, `READ` and `WRITE` keep their meaning: they are closed to a credential that the user limited to
     chosen objects. The item routes use the new `READ_CHOSEN`, `WRITE_CHOSEN` and `DELETE_CHOSEN`, which end in
     `.selects()` and open a route to such a credential. Use them for your own route only if its handler filters by
     `caller.selection(..)`. Otherwise that credential reads all of its data, and the compiler does not report it.
     `DELETE` is gone. If your own route uses it, declare a rule without `selects()` for it.
   - Copy the new files `pending_actions.rs` and `selectable.rs` of `<app>-api`, `pending_actions.rs` of
     `<app>-ports`, `pending_actions.rs` and `selectable_items.rs` of `<app>-postgres`, and the tests
     `chosen_objects.rs`, `pending_actions.rs` and `write_fence.rs`. Declare them in each `lib.rs` and in
     `backend/tests/main.rs`. In a product without a worker, add `serde.workspace = true` to the `Cargo.toml` of
     `<app>-ports`.
   - Wire them: `ApiPorts` has the new types `SelectableObjects` and `PendingActions`, `ApiState` has the new field
     `pending_actions`, and `credential_api` takes the selectable objects as its third argument. In `<app>-bin`, take
     over `credentials.rs` and pass `product_pending_actions(items, manage_url(config)?)` in `bin/api.rs`.
   - Add the routes to `ROUTES` in `access.rs`, all as `SessionOnly`: `GET /selectable/{type}`,
     `GET /pending-actions`, `POST /pending-actions/{id}/approve` and `POST /pending-actions/{id}/reject`.
   - Add `write_limit_per_day`, `spend_limit_per_day`, `ask_first` and `resources` to struct literals for `ApiToken`,
     `ClientGrant`, `NewApiToken` and `ClientGrantChange`. In a custom `ClientGrantStore`, `change` now returns
     `ClientGrantChangeError` instead of `ClientGrantStoreError`.
   - Add an arm for `ApiTokenError::InvalidResources` and `ClientGrantError::InvalidResources` where you match on
     these errors. The template answers them like the other invalid fields.
   - Handle the new `RecheckError` variants: `LimitReached` (HTTP 429; a worker rechecking who started a job treats it
     as allowed), `OperationReused` (HTTP 409 `operation_id_reused`), `SelectionUnsupported` (HTTP 403
     `selection_unsupported`) and `OutsideSelection` (HTTP 404). The template carries them through `RepositoryError`,
     which has the new variants `NoWriteFence`, `GrantLimitReached`, `MustAskFirst`, `SelectionUnsupported` and
     `OutsideSelection`. Map them in `map_service_error` and in the MCP crate.
   - A method that spends credits must call `Caller::reserve_spend` instead of a plain recheck.
   - If you keep API tokens in a table of your own, `Caller::recheck` and the recheck of a started job do not read it.
     Keep calling `Caller::recheck_own_token` in each write transaction, and `recheck_own_token` in a job.
   - In `ProductErasure`, call `erase_owner_pending_actions` before anything else, also before your own rows. Then
     erase the product rows, grants and tokens, `erase_owner_spend_holds`, `erase_owner_credential_usage` and last the
     owner row. Another order can deadlock with a running write or approval. Extend the seed in
     `subject_erasure.rs`.
   - Add the category `pending_actions` to the data export. `EXPORT_CATEGORIES` is an array with a fixed length, so
     correct the number after a merge if you added a category too.
   - In `data-inventory.toml`, add `[tables.credential_usage]` (including `spent`), `[tables.spend_holds]`,
     `[tables.pending_actions]` and the tables `baukit_audit_archive_chains`, `baukit_audit_archive_segments`,
     `baukit_audit_archive_objects`, `baukit_audit_archive_owners` and `baukit_audit_archived_consents`. Add the
     columns `write_limit_per_day`, `spend_limit_per_day` and `ask_first` to `api_tokens` and `client_grants`,
     `resources` to `api_tokens`, and `decision` and `pending_action_id` to `baukit_activity_entries`.
     `baukit check data-inventory` names each one that is missing.
   - Mark permissions that may ask first with `.askable()` and pass them to `with_ask_first` on both credential
     services. Existing credentials keep an empty `ask_first`. Do not expose the ask-first setting in the UI until all
     old pods are gone, and backfill `ask_first` for grants that gained a `delete`, `send` or `spend` permission during
     the rollout.
   - Implement `ActionRunner::record_rejection_in`. Pass `Caller` to `approve`, `reject` and `list_for_owner`. Handle
     `ActionRun::Refused` (`ActionRun` is no longer `Copy`, `Clone` or `Eq`). For send jobs, use `claim_approved_send`,
     `recheck_approved_send`, `record_refused_send` and `repeat_approved_send`, passing `&[]` as `touched` when no
     object is known.
   - Set `decision` on `NewActivity` and `ActivityEntry` literals, and `ask_first` on `AuditAction` literals.
     `EVENT_VERSION` is 3, and entries of versions 1 and 2 still verify.
   - Note that `PATCH /agent-grants/{id}` without a limit field now keeps the existing limit, and `null` removes it.
   - Take the new rows of `docs/threat-model.md` from the render, with your own migration numbers and row numbers.
   - Optional, to let people limit a credential to your own objects: name the container with `Permission::within`,
     apply `selects()` on routes, filter in SQL with `AND ($2::uuid[] IS NULL OR <container_col> = ANY($2))` (never in
     Rust after `LIMIT`), and check both containers on a move. Pass `caller.selection(PERMISSION)` to every query, call
     `recheck_objects` in the transaction of each write, and serve the objects at `GET /selectable/{type}`. Leave
     create, sync and export without `selects()`. The item code of a fresh render shows each part.
5. Backends with an MCP endpoint (`baukit-mcp`): set `asks_first` and `selects` on every `ScopedTool`. Tools without
   `selects: true` are hidden from and closed to credentials limited to chosen objects. If a permission is askable, wrap
   the MCP policy in `ClientGrantPolicy`. Without it, a token that has to ask gets `must_ask_first` on every tool.
6. Backends with background jobs started by API tokens or OAuth clients: store the permissions that admitted the
   request on the job.
   - Add `#[serde(default, skip_serializing_if = "Option::is_none")] needed: Option<NeededPermissions>` to `Requester`
     (which is no longer `Copy`). Fill it from `Caller::needed()` and refuse to start a job when it is `None` for a
     token or client.
   - In the worker, replace `recheck_credential` with `recheck_started_job`, passing every permission any route needs
     for that job kind as `declared` and `&[]` for `touched` when no object is known.
   - In tests that start a job with a hand-built token or client `Caller`, add `.with_needed(&[..])`.
7. Backends implementing `SuiteApi` or receiving webhooks: implement `SuiteApi::registered_peer` on your own `SuiteApi`
   types, and instrument incoming webhooks and unguarded outbound calls.
   - Add `.route_layer(baukit_http::count_webhooks("<name>"))` to each webhook route, matching its `[ingress.<name>]`
     entry. Return `401` for a bad signature and `422` for an unusable event. Suite routes count automatically.
   - Wrap outbound calls that bypass `baukit-egress` (such as SMTP or vendor SDKs) in
     `UnguardedCalls::new("<name>", Some(host))` and declare `[egress.<name>]`.
8. All products: run `baukit check data-inventory` and fix every finding. The check now fails on non-literal egress
   names, `flagd`, vendor SDKs, allowed browser origins and vendor webhooks without an entry.
   - Pass a string literal as the destination name in `GuardedClient::new("name", options)`. In `probe.rs`, replace
     `PROBE_CLIENT` with `"readiness-probe"`.
   - Add `[egress.flagd]` (role `own-infrastructure`, `config = "flags.ofrep_url"`) if the backend uses `baukit-flags`,
     and `[egress.readiness-probe]` with the product's name as `recipient` and `callers = ["outside-chart"]`.
   - Add a `[egress.<name>]` entry with `side = "client"`, `recipient_id` and no `callers` for each vendor SDK the web
     or mobile app reaches directly (RevenueCat, PostHog, `expo-notifications`, Clerk with
     `config = "CLERK_PUBLISHABLE_KEY"`).
   - Add a client entry with `hosts = [...]` or `config = "SLOT_NAME"` (without `EXPO_PUBLIC_`) for every other host or
     policy slot in `csp/origins.ts`.
   - Declare each webhook as `[ingress.<name>]` with `sender`, `route = "POST /path"`, `purpose`, `location` and `data`.
   - Run `baukit compliance render` and `make architecture`, then commit the updated files.
9. Backends with Rust integration tests: consolidate test port sets into one `TestPorts` type per test program.
   `baukit check test-programs` now fails when a test program implements `ApiPorts` more than once.
   - Copy `backend/tests/support/ports.rs`, `failing.rs` and, with sign-in, `account_ports.rs`, `erasure.rs` and
     `world.rs` from the template. With sign-in, also copy `product_credential_stores` in the bin crate.
   - Replace each swapped test port with an enum that has one variant per fake and implements the port by matching.
   - If you keep your own copy of `tests/conformance.rs`, add `/selectable/{type}` to the routes that the cross-tenant
     test leaves out, as the template does.
   - Replace other test port sets with `TestPorts` and delete them. If a test program cannot use one set, list it under
     `[test-programs.port-sets]` in `baukit-check.toml` with a reason.
10. Web and mobile apps with `@baukit/api-runtime` permissions pages: update your permissions forms and handlers.
    - First run `make openapi` and `make openapi-client`, because the new forms use the new types. Commit
      `openapi.json`, `permissions.json` and the generated clients.
    - Copy `src/permissions/` in web and mobile, `src/text-field.tsx` in web and `src/test/permissions-api.ts` in
      mobile. In `src/styles.css`, take over `grid-template-columns: minmax(0, 1fr)`, or a long name makes the page
      wider than the screen.
    - Copy `e2e/qa-permissions.ts`, `e2e/tests/permissions.spec.ts` and the new `questions.spec.ts`,
      `chosen-objects.spec.ts` and `permission-forms-width.spec.ts` in web, and the new files in `e2e/stack/`.
    - If you maintain your own permissions forms, pass the known permissions list as the first argument to
      `invalidTokenFields`, `invalidGrantFields`, `newToken`, `grantChange` and `isGrantChanged`. Send `newToken(known,
      form)` instead of the raw form.
    - Add translations for `daily_limit_reached`, `operation_id_reused`, `writeLimitPerDay`, `spendLimitPerDay` and
      `resources`. Always display `lostChoices`. Add selectable object texts in `src/permissions/object-copy.ts`, and
      add texts for any custom pending-action `kind` in `question-labels.ts`.
    - The choice "Ask me first" shows for each permission that the backend marks as `.askable()`, and its route needs
      the rule `Access::AsksFirst`. Code that builds a `TokenForm` or `GrantForm` by hand adds `writeLimitPerDay: ''`,
      `spendLimitPerDay: ''`, `objects: {}` and `askFirst: {}`. Finish the backend rollout before you publish the new
      web or mobile version, because an old pod drops `askFirst` without an error.
11. Web and mobile apps with `@baukit/data-contracts`: update custom `ProfileErasureMarkerStore` implementations and
    handle unanswered erasures.
    - Replace a custom marker store with `StoredProfileErasureMarkers`, or update it to implement
      `mark(subject, stage)` and `stageOf(subject)` instead of `mark(subject)` and `isMarked(subject)`.
    - Call `confirmProfileExists` where a profile request succeeds. The templates do it when `profileConfirmed` is
      true: set it in `src/auth-session.ts` in web and in `app/_layout.tsx` in mobile.
    - Show the unanswered-erasure notice on the signed-out page. Copy `src/unanswered-erasure.tsx` and its test in web
      and render `<UnansweredErasure>` in `identity-panel.tsx`. In mobile, also copy
      `src/unanswered-erasure-context.ts` and take over `src/local-data.ts` and `app/(auth)/sign-in.tsx`. Take over the
      new texts in `delete-profile-copy.ts`, and update your `docs/local-data-retention.md` from the render.
    - If you implement `SessionPersistence` in test doubles or wrappers, add `hasUnansweredErasure` and
      `deleteUnansweredErasures`.
12. Web and mobile apps with `@baukit/api-runtime` and `sessionSubject`: update late-answer handling. With
    `sessionSubject` set, any API response (or body read) arriving after another account signed in now rejects with
    `account_changed`.
    - Treat `account_changed` after a write as "may have been saved", not "nothing was saved".
    - Give the erasure client a runtime without `sessionSubject`, as the templates do. Read its access token once, when
      the deletion starts, and let `tokenProvider` return that value. If it asks the session again, a deletion that a
      retry sends after another sign-in carries the token of the next person. `createDeleteProfileClient` in
      `src/delete-profile.ts` shows it.
    - Remove manual late-answer checks around API calls, but keep them for streams read from `response.body`.
    - In web, merge `loadingText` into `web/e2e/tests/qa.ts` and into `QaConfig` in `web/e2e/qa.config.ts`. The
      template's `qa-smoke.spec.ts` and `explore/properties.ts` import them, so without them `tsc -p e2e` fails.
13. Web and mobile apps with `@baukit/purchases-core` or `@baukit/suite-client`: pass `{ passNetworkHold: true }` on
    user-triggered retries and update bound callbacks.
    - Change `onClick={load}` to `onClick={() => void load({ passNetworkHold: true })}` and `useAsyncData(store.load)`
      to `useAsyncData(useCallback(() => store.load(), [store]))`. The old forms no longer compile.
    - Call `refresh({ passNetworkHold: true })`, `load({ passNetworkHold: true })`, `retry`, `approve`, `deny`,
      `connect` and `run` only on a user press, never on a timer or app resume. Inside `run`, use the client passed to
      the callback.
    - Forward `PlanReadOptions` or `SuiteRequestOptions` in custom `EntitlementBackend`, `fetch` wrappers,
      `SuiteTransport` and `SuiteLinkedMachine` `refresh` callbacks. Do not replace the error `fetch` rejects with in a
      custom `EntitlementBackend`.
    - Update suite transport tests that assert exact arguments to expect `{ passNetworkHold: true }` as the fourth
      argument for press actions.
14. Web and Expo web apps with a service worker: remove `skipWaiting()` from `install` and switch to `createBuildCache`.
    `baukit check patterns` (`js-skip-waiting`, `ts-skip-waiting`) now fails on `skipWaiting()` outside a `message`
    listener.
    - Copy `scripts/build-sw.mjs` and its test. In web `package.json`, run `node scripts/build-sw.mjs --list-files dist`
      after `vite build` in `build`, `scripts:inventory` and `build:e2e`. In Expo, `build:sw` with `--output-dir dist`
      handles it.
    - In `sw.js`, register `onInstall` and `onActivate` from `createBuildCache` (`@baukit/pwa-web`), write to
      `build.name` in `putCache` and call `caches.match` in `matchCache`. Remove manual `skipWaiting()` on install and
      manual cache cleanup.
    - Ensure every path in `pages` responds without a redirect, and register the worker only in production builds.
    - If a worker must take over immediately, add `// ast-grep-ignore: js-skip-waiting -- <reason>` above the call.
15. Platform overlays running the tail-sampling OpenTelemetry collector: check your collector deployment and arguments.
    `deploy/platform/validate.sh` now fails if the tail-sampling collector has more than one replica, a strategy other
    than `Recreate`, a non-Deployment workload or an autoscaler.
    - Set `replicas: 1`, `strategy: Recreate` and remove any autoscaler on the tail-sampling collector.
    - The collector now listens on port `8889` for `service_graph` metrics and adds a second argument
      `--config=/etc/otelcol-contrib/service-graph.yaml`. Update any overlay that patches `args` by index. If your
      overlay pins a different collector version, `check_service_graph.py` fails; remove the argument and the
      `service-graph` `PodMonitor` as shown in the `observability-stack` README to disable it.
16. Backends with browser sessions and web or mobile apps with one-time code links: add the sign-in return route.
    - In `access.rs`, add `(Method::POST, "/auth/session/return", Public)` to `ROUTES`. In `compose.rs`, add
      `"/auth/session/return"` to `BROWSER_SESSION_ROUTES` (length 4). In `tests/composed/support.rs`, add
      `("POST", "/auth/session/return")` to `LATE_ROUTES` (length 10).
    - Take over the changes in `src/sign-in-return.ts` and `src/routes.ts` in web and mobile. In web, also take
      `src/auth-session.ts`, `src/sign-in/port.ts`, `src/sign-in/provider-client.ts` and `src/held-page.test.tsx`.
      In a phone app that also runs in the browser, without a separate web app, copy `src/held-page.ts` and take over
      `src/web-sign-in-return.ts` and `src/sign-in/browser-client.ts`.
    - For each page with a one-time code: in web, name the query parameter in `SIGN_IN_SECRETS`; in Expo, add `opensAt`
      to its `memory` route and add that address as a screen. Read the code with `useHeldParams` and redeem it only
      after a button press.
17. Backends with OAuth clients: expect HTTP 401 `unauthenticated` (with challenge `invalid_token`) instead of 403
    `permission_denied` when `check_client_grant` runs for an erased or missing account. A `GrantOwner` returning
    `None` for another reason now returns 401 too; ensure clients that re-authenticate on 401 cap their retries.
18. Backends with sign-in: update the forced-failure conformance test so each route fails at its own port. Copy
    `tests/conformance.rs` and `tests/support/failing.rs` from the template, and list routes without a port in
    `without_forced_failure`.
19. Backends with Keycloak: update the German e-mail theme to use informal German ("du") matching the sign-in pages.
    - Copy `keycloak/themes/baukit-accessible/email/`, `scripts/reconcile_keycloak.py`,
      `scripts/keycloak-theme-realm.mjs`, `scripts/keycloak-theme.browser.mjs` and their tests.
    - Add `"emailTheme": "baukit-accessible"` to `keycloak/realm.json` (or `"keycloak"` for formal German) and
      `"emailTheme"` to `realmFields` in `keycloak/reconcile.json`.
    - Remove `emailTheme` from the realm in `backend/tests/local_realm.rs` and run `make dev`.
    - Copy `scripts/keycloak-theme-chromium.mjs`, `scripts/keycloak-theme-product.mjs`,
      `scripts/test-keycloak-theme-patches.sh` and the `keycloak-theme-browser-test` target of the `Makefile`. The
      test then signs in as the administrator you pass in `KEYCLOAK_ADMIN_USERNAME` and `KEYCLOAK_ADMIN_PASSWORD`.
    - PWA products without a web app: add `@playwright/test` to `mobile/`, `e2e/` or the root to run the theme
      browser test.
20. Mobile apps: increase tap areas on standalone text links to at least 44 dp. Copy `mobile/src/text-link.tsx`,
    `mobile/src/text-link.test.tsx` and `mobile/src/touch-target.ts`. Replace each standalone `<Link>` with
    `<TextLink href label />` (using `danger` for deletion links) and remove its `link` style. Keep `<Link>` inside
    sentences. Import `TOUCH_TARGET` instead of a local constant.
21. Apps using `@baukit/sync-client`: before signing out or deleting local data, check for unsent changes with
    `countUnsentChanges`, not `pendingCount` (which can be `0` while changes are still waiting).
22. Products with saved trace queries for `baukit-egress` or `baukit-http`: update span kind filters from `internal` to
    `client` for `egress.request` and `server` for `http.request`.
23. Products with observability alerts: update alert rules and runbooks for `BaukitAuditChainBroken` and
    `BaukitMaintenanceStale`. Update any custom dashboards or rules on `audit_chain_broken_tenants` to select the count
    paired with the newest `audit_chain_last_verified_timestamp_seconds`.
24. Products using `scripts/gate.py`: copy `scripts/gate.py`, `scripts/gate.test.py` and `docs/quality-gate.md`. The
    gate now counts two cores per browser worker. If `playwright` or `webkit-repeats` is set under
    `[quality.max_cores]`, double the value or remove the entry.
25. Mobile products with Android QA scripts: copy `mobile/scripts/qa/android.sh`, `android-engine-google.sh`,
    `run-maestro.sh`, `run-maestro-split.sh`, `local.sh.example` and `test_android.py`, plus the Android targets in the
    root and mobile Makefiles (and `scripts/quality-gate.sh` and `scripts/gate_results.py` in strict products).
    - Update custom scripts that start or stop the emulator to call `android.sh`, and update `local.sh` hooks that read
      `$adb` or `$sdk_root` (no longer set by `run-maestro.sh`).
    - Add a reason comment to every `google-only` tag (`- google-only # why`); `test_android.py` now fails without one.
    - Tests that copy a list of QA scripts must include the new files.
26. Optional: Backends with `baukit-suite` hub integration: adopt the new hub helpers (`KnownSubjects`,
    `deliver_erasure_receipt`, `HubPreferences`, `Acknowledge`). Copy `HubErasureCompletions` in
    `backend/crates/<app>-api/src/platform.rs`, `backend/tests/platform_integration.rs` and `docs/platform.md`, and
    alert on the log line "the hub refused the erasure receipt".
27. Optional: Mobile apps: replace custom label-and-switch rows with `SwitchRow` from `@baukit/a11y-core/native` and
    `deriveSwitchColors` from `@baukit/ui-tokens`. Pass `label`, `hint`, `onChange` and `pending`, and query rows in
    tests by role `switch` and their label.
28. Optional: Backends with `baukit-auth`: replace hand-rebuilt `Principal` values with `verified.with_subject(..)`.
29. Optional: Products enabling the audit archive (`baukit-audit` + `baukit-archive-s3`): follow
    `docs/guide/audit-archive.md`.
    - Copy `baukit-audit` migrations `0005_baukit_activity_archive.sql` (if archiving activity feeds, after
      `baukit-credential-vault` migrations) and `0006_baukit_activity_requests.sql` (for user activity archive
      requests). Step 1 already adds `0004_baukit_audit_archive.sql`.
    - Check that the app login has no `INSERT, UPDATE, DELETE` on the five tables of `0004`, and give the archive job
      its own login with the grants in `baukit-audit/README.md`.
    - Add `[egress.audit-archive]` to `data-inventory.toml` (plus `baukit_activity_feed_keys` and
      `baukit_activity_blocks` if using `0005`), and add an exception with a date for `RUSTSEC-2026-0543` in
      `backend/deny.toml` and `osv-scanner.toml`.
    - Configure `ArchiveStores` with a `StoreId`, ensure the bucket refuses overwrites, keep `job_timeout` at 10 minutes
      or more, and install the `BaukitAuditArchiveBroken`, `BaukitAuditArchiveOverdue`, `BaukitAuditArchiveStale`,
      `BaukitAuditArchiveExpiredHeld` and `BaukitAuditArchiveRefused` alerts and runbooks.
    - To show archived activity in web and mobile, set `archive: true` in `src/activity/options.ts` and copy the
      `src/activity`, `routes.ts`, `text-field.tsx` (web) and `freshLogin` auth changes from the templates.
30. Optional: Flux GitOps repositories: run `baukit platform architecture --write` and `baukit platform observe` to
    generate the platform map.
    - Add `platform-map.toml` in the repository root with `[[member]]`, `[groups]`, `not_a_call`,
      `[kinds."<group>/<Kind>"]` (for unknown CRDs) and `destinations_rule = "<path>"` (to generate the `PrometheusRule`
      for `BaukitEgressDestinationUndeclared`).
    - Upgrade both observability charts and grant the kubeconfig `get` on `services/proxy` in namespace `observability`.
31. Optional: Mobile products on Linux x86_64 with Docker: run non-browser Maestro flows on `apksim` by building the
    image with `bash mobile/scripts/qa/android-apksim-image.sh build` and setting `android_engine = "apksim"` under
    `[quality]` in `baukit.toml` (or `BAUKIT_QA_ANDROID_ENGINE`). Flows tagged `google-only` still run on Google's
    emulator.
32. Backends and TypeScript apps using `baukit-suite` or `@baukit/suite-client`: handle `SuiteStoreError::Refused` in
    Rust and `unavailable` in TypeScript `SuiteErrorCode` maps (`SUITE_ERROR_CODES` and the OpenAPI `SuiteErrorCode`
    schema also include `"unavailable"`). Exhaustive matches fail to compile until updated.
    - Add an arm for `SuiteStoreError::Refused` in Rust, and `unavailable` in TypeScript maps on `SuiteErrorCode`.
    - If a port returned `LinkRevoked` or `LinkInactive` because a consent is missing, return
      `SuiteStoreError::Refused`. After a refused inbound event, the person has to enable the link again.
33. Backends with fuzzing workflows or `scripts/quality-gate.sh`: pin the fuzzing nightly toolchain by date.
    `scripts/rust-toolchain-pin.test.py` now fails on an unpinned `nightly` or differing dates, and `baukit check`
    fails if `baukit.toml` names `rustc-nightly` without defining it under `[quality.cache.probes]`.
    - Replace `toolchain: nightly` with `toolchain: nightly-2026-12-28` in `.github/workflows/ci.yml` and
      `.github/workflows/nightly.yml`.
    - Copy `scripts/quality-gate.sh`, `scripts/gate_results.py` and `scripts/rust-toolchain-pin.test.py` from the
      template.
    - Remove `rustc-nightly` from `[quality.cache.steps]` or probe lists in `baukit.toml` unless you define it under
      `[quality.cache.probes]`.
34. Optional: Backends using `baukit-data-subject` or `baukit-sync`: adopt the new consent lock helper and update any
    function-value references to revision helpers.
    - Replace a copied consent lock query with `consent::lock_consents` (or `consent::try_lock_consents`).
    - If you pass `next_revision` or `current_revision_for_update` as a function value with the old `&mut Transaction`
      signature, wrap it in a closure. Direct calls stay the same.
35. Phone apps: give each page one main heading in the web build. Copy `mobile/src/bar-title.tsx` and its test, and
    add `...barTitleOptions()` to the `screenOptions` in `mobile/app/_layout.tsx`. On the web the title in the bar is
    then plain text, so give each page its own heading with `accessibilityRole="header"`. A page that showed its title
    only in the bar has no `h1` without it. iOS and Android keep the title of the system.

    Copy `mobile/src/settings/settings-screen.tsx`. With sign-in, also merge `mobile/app/(tabs)/index.tsx`: the
    product name is the heading of the start page, and focus moves to it when the page opens. A Jest test that renders
    this screen without a router needs a mock for `useFocusEffect` from `expo-router`. With a backend and sign-in,
    also copy `mobile/src/permissions/` and `mobile/src/activity/`. On the web, focus now moves to the title of these
    pages when they open. A heading of your own that you pass to `useRouteHeadingFocus` needs `tabIndex: -1` on the
    web, as in `account-page.tsx`.

    Give your own headings below the page title `aria-level={2}` or `{3}`. Without it each one is an `h1` on the web.
    A browser test that looks for the dialog of a page by its role now finds one, with its title as the name.
36. Phone apps with sign-in and a web build, but without the web app: copy `mobile/src/session-wait.tsx` and its test,
    and merge `mobile/app/_layout.tsx`. `AuthGate` calls `useSessionWait(auth)`, and `AppNavigator` shows
    `SessionWait` in place of the `Stack` until the first session restore is over. A direct link then no longer mounts
    the start tab behind the page. A Jest test that renders the root layout on the web needs `initializeI18n` first,
    and a signed-out link reports `/sign-in` as its path.
37. Phone apps with sign-in: report the failures that the sign-in client hides behind its retries.
    - Copy `mobile/src/sign-in-failure.test.ts`, add `subscribeFailure` to `SignInClient` in `mobile/src/sign-in/port.ts`
      and the call of `authClient.subscribeFailure` to `mobile/src/api.ts`. Telemetry then gets each distinct failure
      once, such as `TypeError` or `OidcError invalid_token_response`, with the component `SignIn`.
    - If you wrap the client yourself, pass `subscribeFailure` through.
    - Copy `mobile/scripts/sign-in-config.test.mjs` and `mobile/scripts/variant-environment.test.mjs`, and drop your own
      placeholders for required addresses from them.
38. Web apps: copy `web/e2e/tests/svg-text-contrast.ts` and `web/e2e/tests/qa-svg-contrast.spec.ts`. The scan no longer
    reports text as cut off when a measured point lies on the edge of the SVG, or when the SVG starts at half a pixel
    in WebKit. Drop a workaround of your own, such as a taller SVG.
39. Backends: `baukit check` fails on a route that a `-bin` crate adds after the rate limiter inside a `.merge(..)`. Move
    `.route(`, `.nest(` and `.merge(` inside, as in `rate_limited(router.route(..), limits)`. `.layer(`,
    `.route_layer(` and `.with_state(` may stay behind it.
40. Mobile apps: copy `run-maestro.sh` and the new `maestro-dead-driver.py` from `mobile/scripts/qa/`. They belong
    together.
    - Your own iOS flows that launch with `clearState: true` need `stopApp: false`. Step 55 of
      [Upgrading 0.52.0 to 0.53.0](#upgrading-0520-to-0530) explains why.
    - With a backend, copy `services.sh` from the same folder too. It finds the backend when `CARGO_TARGET_DIR` is set.
41. Mobile apps: copy `mobile/src/settings/choice-group.tsx`. Its choices now have the border color `theme.color.muted`,
    because `theme.color.border` is close to the background color. Use `muted` for the border of your own input fields and
    choices too. With a backend and sign-in, also copy `mobile/src/permissions/`: its pages end above an open keyboard,
    and the first tap on a button works while the keyboard is open.
42. Web and mobile apps: set `glob@13: 15.0.20`, `glob@14: 15.0.20`, `js-yaml@3: 3.15.3`, `js-yaml@4: 4.3.3`,
    `minimatch@10: 11.0.31`, `minimatch@11: 11.0.31`, `ws@7: 7.5.16` and `ws@8: 8.23.4` under `overrides` in
    `web/pnpm-workspace.yaml` and `mobile/pnpm-workspace.yaml`, then run `corepack pnpm install` in both folders. `osv`
    reports GHSA-c2rc-mfgr-7g6v, GHSA-hp5p-9wvv-f553 and GHSA-ph72-6qx5-m2gq for older glob versions,
    GHSA-2xrw-5p2q-h55j for js-yaml, and GHSA-rx28-c24h-x234, GHSA-w7p6-25gg-jppr, GHSA-25qv-j4h4-x525 and
    GHSA-8862-65x6-997w for ws. glob 15 needs minimatch 11.0.31 and has no stream functions. If your app depends on
    glob 10.4 or newer directly, move it to 15 too.
    `anyMatchAsync` in `@expo/cli` 57.0.35 calls `globStream`, which glob 15 lacks. Nothing calls `anyMatchAsync` there,
    so check that again when you update Expo.
    - Mobile apps: also copy `mobile/scripts/qa/test_android.py`. A script call in it may take 60 s instead of 15 s.

## Upgrading 0.52.0 to 0.53.0

1. Web and mobile apps with sign-in: replace the last sentence of your copy of `docs/local-data-retention.md` with the
   one from a fresh render. A report that a profile is erased while its data is open now survives the end of the app,
   and the next start deletes the data. No code change is needed.
2. Backends: the migrate binary rebuilds indexes that an interrupted `CREATE INDEX CONCURRENTLY` left invalid. Before,
   the next run skipped the build and recorded the migration as applied.
   - Copy the part from `let applied = migrator.run(&pool).await;` to `applied?;` from
     `backend/crates/<app>-bin/src/bin/migrate.rs` of the render. It calls `baukit_ops::repair_invalid_indexes` also
     after a failed migration, because a later migration may need the index.
   - Look at each database before the upgrade: `SELECT indexrelid::regclass FROM pg_index WHERE NOT indisvalid;`. The
     first migrate run rebuilds the indexes it lists in the app's schema. That takes as long as building them new and
     doesn't block writes.
   - If migrate stops with "indexes that PostgreSQL does not use are still invalid", it names each index and the
     reason. For a unique index over duplicate rows, remove the duplicates and run migrate again. After a lock timeout,
     run it again once the long transaction has ended. For "permission denied", give the table to the role that owns
     the database.
   - An invalid index of a partitioned table is not repaired. Attach the missing partition indexes yourself.
   - Step 59 of the upgrade to 0.52.0 and the hint of migration 0029 say to drop and rebuild an invalid index by hand.
     With this version, running migrate again is enough.
3. Products that record CreditSpend traces: add `order` to the args of `CreateJob` and `attempt` to the args of `Settle`,
   in the recorder and in golden files. Use `run_first` if the worker may run the job before the hub answered the
   settle. Golden traces that were rejected only for that reason are accepted then, so remove `_rejected_at_N` from
   their names.
4. Products that spend credits: compare your worker and your error codes with "Settle first or run first" and "Repeats
   and answers to the client" in [platform-receiver.md](../platform/platform-receiver.md).
5. Products that issue API tokens: pass the permissions and an expiry to `NewApiToken::new`. Permissions have the form
   `<resource>:<action>` with the action `read`, `write`, `delete`, `send`, `spend` or `fetch`, and the expiry is at
   most 365 days away. Offer 90 days as the default in your form. A permission in the old form matches no rule, so
   rename the stored permissions of existing tokens in a data migration. Or delete the tokens and let people create new
   ones, but never a token that a machine got once and can't ask for again, such as that of an installed agent. An old
   token without an expiry still signs in.
   One name is the permission of a token, of a route and of a tool, and the scope at the identity provider. So rename a
   scope with another form, for example `shop:library.write`, there too, as in step 11.
   If another product or a hub connects to yours, neither side can rename first. Your API refuses the old names, and a
   hub that asks for names the identity provider does not know gets no token. Add the new scopes at the identity
   provider next to the old ones. Release your product together with its entry in the hub, let people connect again, and
   only then delete the old scopes.
6. Products that sign in with `OidcVerifier`, such as Keycloak: name your own web app, mobile app and browser-session
   client with `OidcConfig::with_first_party_clients` before you add the access table. Without the list every token
   counts as an agent's, and your own app gets 403. Clerk and WorkOS need no list. A generated backend sets the list
   in its configuration, see step 23.
7. Web and mobile apps: show every page in the chosen language. Mobile apps with sign-in also keep notices out of the
   status bar.
   - Copy `mobile/src/below-notice.tsx`, `profile-failure.tsx`, `notice-inset.test.tsx` and `auth-feedback.ts` from the
     render, and merge `mobile/src/auth.ts`.
   - In `mobile/app/_layout.tsx` take `ProfileFailure` out from above `<Stack>` and give the stack the
     `layoutWithNotice` of the render as its `screenLayout`. A page then shows the notice below its header, because the
     native header always adds the height of the status bar itself. In `mobile/app/(tabs)/_layout.tsx` add
     `showsNotice`, wrap `<Tabs>` in `<BelowNotice shown={showsNotice}>` and set `paddingTop` of the scene to
     `showsNotice ? 0 : insets.top`.
   - Add `signInFailed`, `signInUnreachable` and `sessionNotRenewed` to both languages in
     `mobile/src/settings/copy.ts`. Replace each `{auth.error}` with
     `{auth.error === undefined ? null : t(auth.error.text)}` and each `{auth.announcement}` the same way with
     `t(auth.announcement.text)`, from the namespace `settings`. Showing the object itself does not compile.
   - Tests that render one of the two layouts need insets. Take the mocks from `authenticated-layout.test.tsx`,
     `account-erasure.test.tsx` and `tab-layout.test.tsx`.
   - Mobile: copy the new keys in `mobile/src/settings/copy.ts` and `mobile/src/localization/{en,de}.ts`. Copy
     `app/(tabs)/_layout.tsx`, `index.tsx` and `workspace/privacy.tsx`, and with sign-in also `sign-in-choice.tsx`,
     `app/(auth)/sign-in.tsx` and `profile.tsx`, or replace the English texts in your own versions. A tab layout reads
     its titles with `t('navigation:today')`.
   - Web: copy `web/src/localization/catalog.ts`, the new keys in `localization/{en,de}.ts` and `settings/copy.ts`, and
     `route-state-view.tsx`, `app-panels.tsx` and `App.tsx`. With sign-in also copy `fill-text.ts`,
     `session-failure.ts`, `auth-session.ts`, `identity-panel.tsx`, `sign-in-choice.tsx`, `consent.ts` and
     `consent-notice.tsx`.
   - Web with sign-in: `AuthSession.authError` is an object. Show `settingsCopy[language][authError.text]`.
     `SignInError` takes `error` instead of `message`. `consentNoticeText` is gone, use
     `settingsCopy[language].analytics.notice`.
   - Copy `page-languages.test.tsx`, for mobile `privacy-page.test.tsx` and `src/test/untranslated.ts`, and for web
     `src/test-untranslated.ts`. Put your product's names into the list `NAMES`. The tests fail for a text that is the
     same in German and English.
8. Apps that sync rows: keep a row that the app cannot store, so that it no longer stops the sync. The section on
   pulling rows in [data-and-sync.md](../guide/data-and-sync.md) has the code.
   - Replace your loop over the pulled rows with `applyPulledRows`. Call it also for an empty last page and for rows in
     a push answer. Store the cursor afterwards in the same transaction.
   - Pass `sqliteRowRefusal` or `dexieRowRefusal` as `refusalOf`. Throw `RowRefusedError` for an unknown type or content
     that the app cannot parse. Pass `releaseUniqueValues` for tables with unique columns.
   - Own Dexie schema: add a table with `DEXIE_REFUSED_ROWS_SCHEMA`, raise the version, and call `enableAttempts` before
     the database opens. Own Expo connection: call `SqliteRefusedRowStore.initialize()`.
   - Clear the refused rows in the transaction that resets the cursor. At the start of a sync run call
     `hasExpiredRefusedRows` and start a full resync when it is true.
   - `applyRow` can get the same row more than once. It must change nothing outside the context it gets.
   - After a run call `setRefusedRows(await countRefusedRows(store))` and show the texts that `refusedRowTexts` from
     `@baukit/sync-client/messages` returns.
   - Implement `refusedRows` in your conformance adapter.
   - The sync no longer needs `foreignKeys: false`. Declare no deferred foreign keys between synced tables.
   - Own `RecordStore` adapters: implement `putMany`, `deleteMany` and `list({ prefix })`, and accept pages of up to
     1,000 records. `encodeRecordCursor` and `decodeRecordCursor` handle the cursor. `describeRecordStoreContract` and
     `describeTransactionalStorageContract` check all of it.
   - Own `TransactionalStorage` adapters and test doubles: the transaction context also has `refusedRows` and
     `attempt`. `attempt` undoes the writes of its callback when that rejects, and the transaction goes on.
   - Optional: an app whose rows fit in memory can swap them in one transaction after `resync_required`, so the list is
     not empty meanwhile. See [first load and full
     resync](../../typescript/packages/data-contracts/README.md#first-load-and-full-resync). Set `fullResync.swap` in the
     conformance adapter to check it.
9. Web products: remove a `BAUKIT_PLAYWRIGHT_CPUS` that you set only because WebKit was slow. The script now gives two
   CPUs per worker.
10. Products whose gate sends steps to other hosts: follow "Temporary files on disk" in
    [gate-remote-steps.md](gate-remote-steps.md).
11. Products with an MCP endpoint: tools, resources and prompts need `permissions` instead of scopes. [Permissions of a
    tool](../guide/mcp.md#permissions-of-a-tool) has the table of actions and hints.
    - Declare each permission once as a constant, for example `Permission::new("notes:write")`. Rename every scope that
      is not `<resource>:<action>` with the action `read`, `write`, `delete`, `send`, `spend` or `fetch`, in the
      identity provider too. A token keeps its old scope names, so people have to connect each client again.
      Step 5 has the order for a product that a hub connects to.
    - Replace `required_scopes: vec![..]` with `permissions: &[..]` and remove `read_only`. Use the constants, because
      `&[Permission::new(..)]` inside a function does not compile.
    - Add `.on_by_default()` to reads that are harmless for every user, not to health, finance or journal data. Mark at
      least one. Otherwise an assistant may sign in without scopes and see no tools.
    - Remove `with_initial_scopes`, which the upgrade to 0.51.4 offered. An assistant asks for write
      permissions later.
    - Set `destructive(true)` in `annotations` on each `write` or `spend` tool that overwrites or ends something for
      good. Before, every tool that writes had this hint, and assistants use it to ask the person first.
    - Export `backend/mcp-tools.json` again and review the changed hints.
12. Products with an `AccessTable`: add a test with `baukit_test::assert_access_table(&router, &table, &document)`. Pass
    the router without its rate limiter, and use a test database. A generated backend has this test, see step 23.
13. Products that let OAuth clients connect, such as AI assistants, can store what each client may do, so that a user
    sees, changes and revokes it. The section [connected OAuth
    clients](../../rust/crates/baukit-auth/README.md#connected-oauth-clients) has the code.
    - Copy `0007_baukit_auth_client_grants.sql` into your migrations and add the foreign key to your owner table with
      `ON DELETE CASCADE`. The header of the file has the SQL.
    - Name the claim that holds the client ID in `PrincipalClaimMapping`. A token without an issuer or a client ID is
      refused.
    - Pass the `read` permissions that a new client gets. Leave health, finance and journal data out. For clients of
      your own see step 22.
    - Allow the routes that list, change, revoke and reconnect only for a session, and test that a second user is denied.
    - Add the grants to the data export and to the data inventory. Never delete a grant that has no `replaced_at`.
14. Products that want an activity feed for the owner of an account can enable the feature `activity` of
    `baukit-audit`. [The activity feed](../../rust/crates/baukit-audit/README.md#the-activity-feed) has the code.
    - Copy `0002_baukit_activity.sql` under your next free number. The default rights of `0031_app_role_grants.sql` cover
      the new tables when the same owner login runs the migration. If you grant rights by table, take them from the README.
    - Write an enum of your actions that implements `ActivityAction`. Return `true` from `merges_repeats` only for edits.
    - Call `record_in` in the transaction of the change, after the change and behind the erasure fence. Record a batch as
      one entry with a count.
    - Call `forget_in` in the account erasure, and add `activity_purges(PostgresActivityLog::new(pool))` to the
      maintenance run.

15. Products with the strict gate: copy the strict files, among them the new `scripts/stack_ports.py` with its test. With
    `full_stack_e2e = true`:
    - Delete your own `step_full_stack_e2e` and your own `docker-network` entry for it. The gate has both.
    - Start Playwright with `--reporter=line,json`. A script that starts it several times writes `checked N tests` to the
      file in `$BAUKIT_GATE_COUNTS` instead.
    - Publish ports in the compose file as `127.0.0.1::8080`, and read the chosen one with
      `python3 scripts/stack_ports.py container SERVICE 8080`. That replaces your own search for a free port.
    - A paired test that reaches `web/` or `mobile/` only through a script needs the folder's name in its `command` in
      `models/verify.toml`. Otherwise the nightly run doesn't install the packages.
16. Web and mobile apps: use the new options of the client packages.
    - Pass `passNetworkHold: true` to the request behind a "Try again" button, and only there. Without it a press during
      the pause after network failures sends nothing. A wrapper around `fetch` must hand `init` on.
    - Apps that sync: show your start page only for the states `unknown` and `syncing`. After a failed first pull the
      state stays `offline-cached` or `sync-error-cached` while the engine retries.
    - Sign-in through Keycloak: pass `locale` to the OIDC clients, for example `() => i18n.resolvedLanguage`, and set
      `internationalizationEnabled`, `supportedLocales` and `defaultLocale` in the realm. For a realm that already runs,
      copy `scripts/reconcile_keycloak.py`, add the three names to `realmFields` in `keycloak/reconcile.json` and run
      `make dev`. An own `BrowserFlowPort` sends `request.uiLocales` as the parameter `ui_locales`.
    - Replace Android switch colors that you picked by hand with `deriveSwitchColors` from `@baukit/ui-tokens`, and
      render the track it returns.
17. Web apps and mobile web apps with their own service worker: store the files of the first visit too.
    - Call `reportLoadedFiles()` from `@baukit/pwa-web` once at the end of `web/src/main.tsx` or in
      `mobile/app/_layout.tsx`.
    - In `sw.js` move the options of `createFetchListener` into a constant, and register the second listener as in [files
      of the first visit](../../typescript/packages/pwa-web/README.md#files-of-the-first-visit).
    - Run `build:sw`. Keep storing the page of `navigationFallback` in the `install` handler.
    - Remove a copy of the snippet that the README had before.
18. Products that sign in with Keycloak: the German pages now say "du".
    - Copy `keycloak/themes/baukit-accessible/login/messages/` to every place where you keep the theme.
    - Copy `keycloak-theme-product.mjs`, `keycloak-theme-realm.mjs`, `keycloak-theme.browser.mjs`,
      `test-keycloak-theme-patches.sh` and `tests/keycloak_theme_product.test.mjs` in `scripts/`.
    - If your product says "Sie", put the formal texts into the `messages_de.properties` of your child theme. Otherwise
      its pages mix both forms.
    - Remove a `languages` text of your own, also from `localizationTexts` of the realm.
19. Mobile apps: pass `{ useNewConnection: true }` as the second argument of `openDatabaseAsync`. The
    [README](../../typescript/packages/data-contracts-expo-sqlite/README.md) says why.
20. Web and mobile apps: take the fixes for deleted profiles, the keyboard and storage that does not open.
    - With sign-in: a deleted profile leaves no key of its deletion request on the device. Copy `src/erasure-request.ts`
      and `src/delete-profile.ts`, and call `forgetErasureRequest` as the last step of the local erase in
      `src/local-data.ts`. `createDeleteProfileClient` takes the profile ID on web, so change
      `src/delete-profile-route.tsx`. On mobile it takes `{ subject, profileId }`, so change `app/delete-profile.tsx`.
    - With sign-in: to find other leftovers, copy `web/src/account-erasure.test.tsx` and
      `mobile/src/device-after-erasure.test.tsx`, and add your own stores. List a key in `DEVICE_KEYS` only when it
      belongs to the device. Otherwise delete it with the account.
    - Mobile: copy `src/failure-report.ts`, `src/spoken-hint.tsx`, `src/settings/choice-group.tsx` and
      `src/preferences-not-opened.test.tsx`, and merge `src/app-shell.tsx` and `app/(tabs)/workspace/items.tsx`. With
      sign-in, also copy `src/local-data-failure.ts` and merge the hint in `app/(tabs)/index.tsx`.
    - Mobile with a web build and no separate web app: also copy `src/settings/choice-group.web.test.tsx`, and add the
      dev dependencies `jest-environment-jsdom` and `@types/react-dom`.
    - Tests that put a sign-in token together: use `fakeAccessToken` from `@baukit/api-runtime/testing`. A token without
      `iss` and `iat` names no account, so a test with it does not reach the code that deletes the data of an erased
      profile.
    - Tests and styles that select `[aria-current]` in the web navigation: the button of the closed section with the
      open page and the button of the profile menu now match too. Select `[aria-current="page"]` for the page itself.
21. Use the shared parts for sign-in tests and for files that an app shares or picks.
    - Web apps with browser tests against Keycloak: in `web/e2e/stack/`, delete `stored-tokens.ts` and
      `stored-tokens.test.ts`. Take `session.ts`, `session.spec.ts`, `sign-in.spec.ts`, `signed-in.ts`,
      `signed-in.spec.ts` and `sync.spec.ts` from a fresh render.
    - Your own browser tests: replace `expectNoToken(await persistedBrowserState(page), tokens)` with
      `await expectNoStoredToken(page, tokens)`, and `recordIssuedTokens(context)` with
      `recordIssuedTokens(context, apiUrl)`. Both come from `@baukit/auth-node/session-testing`.
    - Mobile apps that share or pick files: replace your own helper with `createExpoSharedFiles` from
      `@baukit/data-contracts/shared-files-expo`, and connect the calls that its
      [README](../../typescript/packages/data-contracts/README.md) names. Name the exports that earlier versions left in
      the cache folder with `isOldExport`. Call `removeAll()` where the app signs out, not whenever it has no account.
22. Products that store the grants of OAuth clients (step 13): check them on each request, and again before each write.
    [Connected OAuth clients](../../rust/crates/baukit-auth/README.md#connected-oauth-clients) has the code.
    - Implement `GrantOwner`, which finds the ID of the owner row for a principal. Add the layer `check_client_grant` in
      front of `enforce_access`, and wrap the authentication policy of `/mcp` in `ClientGrantPolicy`.
    - `ManageUrl` is the absolute address of the settings page where a person changes the grant. Read it from the
      configuration, so a wrong one stops the start.
    - Call `Caller::recheck` in every write transaction, after your own statements and before an audit entry. Store
      `Caller::via` with a job and call `recheck_credential` in the transaction in which the job writes. API tokens need
      this too, because a user can revoke them. `recheck` reads them from `api_tokens`. If you keep tokens in your own
      table, read the row yourself and call `Caller::recheck_own_token`, or `recheck_own_token` in a job.
    - An account erasure takes its locks in the order of your writes, or an erasure and a write can end in a deadlock.
      First lock the row that your writes lock first, such as the sync counter of the owner. Then delete your own rows,
      then the grants and API tokens, then the owner row, and write audit entries last.
    - If your writes lock the owner row first, so does the erasure. An insert into a table with a foreign key to the
      owner row locks it too. Every change of a grant must then run in `with_security_feed`, with a grant store that
      records through `FeedAuditEvents` (step 31). It takes the subject lock of the erasure before its first row.
      Without that, a reconnect that holds its grant and waits for the owner row can deadlock with the erasure.
    - An exhaustive `match` on `PolicyDenial` needs an arm for `GrantRequired`.
    - Products that ship their own client next to the web and mobile app, such as a browser extension or a command-line
      tool with the device flow: name its client ID and its permissions with `ClientGrantService::with_own_clients`.
      Otherwise it can only read until the person allows more on the settings page. Don't add it to
      `auth.first_party_clients`, because that gives it every right of the person. The grant ends after 90 days, so show
      the person `manageUrl` from the answer `grant_required`.
    - A hub of your own that signs in to your products as an OAuth client needs the same entry in each product, with the
      permissions that the hub may ask for. Without it the grant starts with the default reads, and a write that the
      person allowed in the hub answers `grant_required`. The 90 days apply to the hub too. Release the hub that shows
      `manageUrl` for `grant_required` before the first product with client grants. Call `with_own_clients` once per
      list, so a browser extension with a public client ID does not start with the permissions of the hub.
    - Never list the client ID of the hub in `auth.first_party_clients`. The grant decides what the hub may do for the
      person. It replaces no consent of your app, so a route that checks a consent keeps that check for the hub.
23. Backends with sign-in: give every route a rule. A route without one answers 403 to everyone, and a route in the
    OpenAPI document without one stops the start. [ADR 0044](../adr/0044-access-rules-per-route.md) has the reasons.
    - Copy `access.rs` from a fresh render into your API crate and write one line per route: `Granted(&[..])` with a
      permission, `SessionOnly` for the account, consents, the export and everything else that only the person may do,
      or `Public`. Use `Public` also for a route that checks its caller itself, such as a webhook with a signature.
    - Copy `permissions.rs` and `rate_limits.rs` into the `-bin` crate, and merge `compose.rs`, `lib.rs` and
      `src/bin/openapi.rs`. Pass every router that you merge late through `protect_routes`, and add its routes to
      `late_routes`. A router merged after it has no access check.
    - With `OidcVerifier`: merge `config.rs`, `lib.rs` and `identity.rs`. Set `auth.first_party_clients`, or
      `<PREFIX>__AUTH__FIRST_PARTY_CLIENTS` as a JSON array, to the client IDs of your own web and mobile apps in every
      environment. The client of an enabled browser session counts without an entry. When your app gets 403
      `permission_denied` on `/me`, compare the claim `azp` of its token with the list. A backend with one verifier per
     issuer needs a list for each issuer.
    - When your code builds a `Principal` itself after it verified the request, for example with your own user ID as the
      subject, carry over who sent it. `Principal::new` alone counts as an agent without scopes, so every `SessionOnly`
      route answers 403 to your own people. Add `.with_session()` only when the request comes from one of your own apps:
      `verified.is_session()` is true, or it carries your own session cookie. For the token of another client call
      `.with_client(..)` and `.with_scopes(..)`, and for an API token use `Principal::from_api_token(..)`. Never call
      `.with_session()` for every request, because an AI assistant would then have the full rights of the user. Test
      both: your own session reads `/me`, and the token of another client gets 403.
    - With an MCP endpoint: use the permission constants of the API crate in the MCP crate.
    - Copy `backend/tests/composed/access.rs` and `backend/tests/support/sessions.rs`, and add your late routes.
    - Run `make openapi`. Commit `backend/openapi.json`, `backend/permissions.json` and the new `openapi.d.ts`.
    - Change tests and clients that expect 405 for a method that a path does not have. They get 403.
24. Web products: copy `web/e2e/tests/qa.ts` and `web/e2e/tests/qa-popup-contrast.spec.ts` from a fresh render. The axe
    scan no longer fails on page text below an open menu. If you limited a scan to the open menu for this reason, remove
    the limit, because it also leaves out everything beside the menu. `qa.ts` now imports
    `@baukit/type-guards`, so add that dev dependency if `web/package.json` lacks it.
25. Phone apps with links or notifications: `useOpenLink()` now opens a link in the tabs that are already open when pages
    such as `settings` lie above them. Those pages close, and the other tabs keep their state.
    - If your app opens a tapped notification with `router.push(link)` or `router.replace(link)`, call
      `const openLink = useOpenLink()` from `@baukit/navigation/expo-router` in the component and use `openLink(link)`.
      From a page above the tabs, `push` and `replace` add a second, empty set of tabs.
    - Don't switch to `router.dismissTo`. It leaves out the start page of the section, and from a tab it does nothing for
      another section.
26. Phone apps with sign-in: a link no longer closes the page while the app deletes the profile.
    - Copy `mobile/src/link-during-deletion.ts` and `link-during-deletion.test.tsx`.
    - In `mobile/src/opened-link.ts`, let `rememberLaterLink` return the link or `null`.
    - In `mobile/app/+native-intent.ts`, let `redirectSystemPath` return `null` while `staysOnDeletion(...)` is true. Its
      return type is `string | null`.
    - In `mobile/app/delete-profile.tsx`, call `useLinksAfterDeletion(auth.subject)` and run the body of `erase` through
      the function it returns.
    - Links that your app opens in other ways, such as from a notification, are not held. Don't open them while
      `delete-profile` is the open page.
27. Phone apps with sign-in: `error instanceof OidcError` also works in Jest with `@babel/runtime` 7.29.14 or older. If
    you added a `transform` with `engine: 'hermes'` to `mobile/jest.config.cjs` for this reason, remove it, and copy
    `mobile/src/error-classes.test.ts`.
28. Copy the scripts that ask a registry again after a reset connection, each with its test. The new gate settings are in
    `docs/gate-shared-host.md` of the product.
    - Strict gate: `scripts/quality-gate.sh`, `scripts/gate.py`, `scripts/gate_admission.py`, `scripts/baukit_cli.py`,
      `docs/quality-gate.md` and the new `docs/gate-shared-host.md`, and link the new document from `docs/README.md`.
      `baukit check` fails while it is missing.
    - Backends: `scripts/release.sh`, `scripts/release-dry-run.test.py` and `scripts/backend-image-smoke.sh`. With
      sign-in also `scripts/test-keycloak-theme-patches.sh`.
    - Web products: `web/scripts/playwright-image.sh`.
    - If the result of a gate step depends on the load of the host, give the step a limit under
      `[quality.admission.quiet_steps]`.
    - If a gate cannot write to the shared CLI folder, delete `~/.cache/baukit/cli-target/v<version>` once.
29. Products with `baukit-audit`: consents and sales have chains of their own next to the main chain of a tenant. Entries
    about consents stay 3 years after the consent ends, entries about sales 10 years after the end of their calendar
    year, and everything else 400 days, also privacy entries, which stayed 3 years before. No migration is needed.
    - While 0.52.0 still runs next to the new version, or after you go back to it, its chain check reports false errors
      and breaks. It can't read entries of the new classes and does not know the new field of `ApiTokenCreated`. It
      deletes nothing because of that, and the check of 0.53.0 accepts the chains again.
    - `tenant_id` holds the tenant, the tenant with `#consent`, or the tenant with `#billing`. Let SQL of your own read
      all three. A join of `baukit_audit_entries` with `baukit_audit_subjects` on `tenant_id` finds only the main chain.
    - `TenantId` allows 1 to 120 bytes and refuses names that end with `#consent` or `#billing`.
    - `DataClass` has the new values `Consent` and `Billing`. Call `RetentionPolicy::cutoff` instead of `period`. No
      setting changes the period of billing entries.
    - `AuditAction::ConsentChanged` takes a `ChangedConsent`. Set `given_at` for a withdrawal. Record a sale with
      `AuditAction::BillingChanged`.
    - `ApiTokenCreated` needs `permissions`. `EVENT_VERSION` is 2, and old entries still verify.
    - `AuditLog::entries`, `AuditLog::head` and `ChainVerifier::new` take an `AuditChain`. `ChainBreak::Chain` replaces
      `ChainBreak::Tenant`.
    - `retain_batch` takes a `RetentionCursor`. Begin with `RetentionCursor::START` and pass `next` until it is `None`.
      `apply_retention` has not changed.
    - In a transaction, write billing entries first, then consent entries, then the others.
    - Products that also store consents with `baukit-data-subject`: in the transaction of the account erasure, replace
      `erase_consents` or your own `DELETE FROM consent_records` with `withdraw_and_erase_consents`, before the entry
      `subject_erased`. It records the end of each active consent and then deletes the records. Without it, the audit
      log can't show later when the person gave a consent and that it ended.
30. Products that store the grants of OAuth clients (step 13): `PostgresClientGrantStore` records each change of a grant
    with `with_audit_events`. Add `with_audit_account` if the owner of a grant is not the subject of the sign-in.
31. Products with an activity feed (step 14): to show sign-ins, tokens and other security events in it, turn on the
    feature `activity` of `baukit-erasure`, wrap your audit events in `FeedAuditEvents` and run each request in
    `with_security_feed`. Begin a transaction that calls `record_in` with `TransactionalAuditEvents::begin` or
    `begin_fenced_write`, also before `Caller::recheck`. After a plain `pool.begin()`, the write and an erasure of the
    same account can block each other, and PostgreSQL ends one of them with 40P01.
32. Web and mobile apps: "Try again" reaches the server while network failures hold the API, and on Android
    a sign-in with OIDC or WorkOS survives the end of the app.
    - `@baukit/auth-native` has the new peer dependencies `expo-linking` and `react-native`. Generated apps have both.
    - `initialize()` rejects once when it cannot finish an interrupted sign-in. Show the error and the sign-in button.
    - A `BrowserFlowPort` of your own awaits `beforeOpen` before it opens the page. Set `startLink` when the platform can
      end the app during a sign-in.
    - `ServerProfileSession` calls `read` with request options. Pass them on to `fetch`. The functions `currentUser` and
      `listItems` of the template take `(init, fetch)` in this order.
    - The delete-profile page calls `poll(operationId, options)`. Pass `options` on to the request.
    - Give `refresh`, `ask` and `fetch` the option `{ passNetworkHold: true }` when a person presses a button, and never
      in an automatic retry.
    - Web: copy `web/src/pressed-load.ts` and use `usePressedLoad` on the pages that load data.
33. Web and mobile apps that sync: the scheduler of `@baukit/sync-client` waits at most 60 s for
    `SyncRateLimitError.retryAt`. If you pass a `retry.delayMs` of your own that was copied from the README, limit it
    the same way: `Math.min(60_000, Math.max(0, Date.parse(error.retryAt) - Date.now()))`. Without the limit, a wrong
    date or a device clock that was set back stops a triggered sync for that long.
    - If your web app deletes an IndexedDB database because its version differs, remove that code. The database can hold
      unsent changes. See [the guide](../guide/data-and-sync.md#never-delete-a-store-because-of-its-version).
    - `503 audit_unavailable` and the `503 rate_limit_unavailable` of `/mcp` have `Retry-After`. A test that compares
      all headers of these answers needs the new one.
34. Products with an activity feed (step 14): `baukit-data-subject` has the route `GET /me/activity`, behind the new
    default feature `activity`. Nothing changes until you mount it. The crate README has a full example.
    - Build `ActivityService::new(PostgresActivityLog::new(pool), labels, accounts)`. `labels` is
      `PostgresCredentialLabels::new(pool)`, or a tuple of it and your own `ActivityLabels` for the names of your
      objects. `accounts` is an `Arc` of the `GrantOwner` that `GrantCheck` uses.
    - Merge `activity_routes` inside the authentication and rate limit layers, and `ActivityOpenApi` into the OpenAPI
      document. The route has no limiter of its own.
    - Add `(Method::GET, "/me/activity", Access::SessionOnly)` to the access table. Do not offer the route as an MCP
      tool.
    - The query parameter `via=session` shows only what the user did in the own session, without a token or an agent.
    - Call `forget_in` for the account in your `ProductErasure`.
    - A crate that sets `default-features = false` for `baukit-data-subject` adds `activity` to its features.
35. Backend products: a 503 now writes one log line with its cause. Change log searches, alerts and tests that look for
    `failed-job requeue failed`, `key rotation request failed`, `operator change not audited; nothing changed`,
    `Suite store unavailable`, or `Suite request failed` of an unavailable answer. They need the text
    `request answered as unavailable`.
    - In your own handlers use `ApiError::unavailable(delay).with_cause(error)` instead of dropping the error or logging
      it yourself. The line has the error chain, the SQLSTATE, the table and the constraint, and no row values.
    - `ApiTokenStoreError::Internal` holds the adapter's error instead of a `String`, and the enum has no `PartialEq` and
      no `Eq`. Compare with `matches!`, and pass an error, a `String` or a `&str` to `ApiTokenStoreError::internal`.
36. Products that sell for credits through the hub: `CreditsError` has the new variants `CoolingDown { retry_after }`,
    `AlreadySettled { charged }` and `AlreadyReleased`.
    - Handle `CoolingDown` where you handle `Unavailable`. Nothing was sent to the hub.
    - `Credits::reserve` with the key of a finished hold answers `AlreadySettled` when the user paid and
      `AlreadyReleased` when not. The code `credits_reservation_finished` is gone. It is `credits_reservation_settled` or
      `credits_reservation_released` now.
37. Products with traces: `baukit models trace` and `baukit models verify` check a folder `models/<Name>/traces` that has
    no trace spec of its own against the spec that baukit ships. They skipped such a folder before, so they can fail
    now. When baukit ships no spec with that name either, add the `<Name>Trace.tla` or remove the folder.
38. Mobile apps with a backend and sign-in: add the page for connected assistants and API tokens at
    `/settings/permissions`.
    - Copy `mobile/app/settings/permissions.tsx`, `mobile/src/permissions/` and `mobile/src/test/permissions-api.ts`.
      Merge the changes in `mobile/app/_layout.tsx`, `mobile/src/routes.ts`, `mobile/src/action-button.tsx`,
      `mobile/src/localization/i18n.ts`, `mobile/src/settings/` and `mobile/.maestro/`.
    - Copy the folder `mobile/modules/recent-apps-picture/`. It hides the app's picture in Android's list of recent apps
      while the secret of a new token is on the screen. In `mobile/.gitignore`, change `android/` to `/android/` and
      `ios/` to `/ios/`, and add `/modules/*/android/build/`. With the old lines Git ignores the Kotlin code of the
      module. Copy the root `.dockerignore`, which leaves out the same paths. Add
      `src/permissions/recent-apps.android.ts!` to `entry` in `mobile/knip.json`.
      Copy `build-android.sh`, `build-ios.sh` and `test_android.py` from `mobile/scripts/qa/` too: a changed file
      in `mobile/modules/` now starts a new prebuild.
    - Add `expo-clipboard` 57.0.2 to `mobile/package.json`. It and the folder above are native code, so build and release
      a new app. An over-the-air update does not bring them, and the page then keeps the secret covered.
    - Give each permission in `backend/permissions.json` a text in `mobile/src/permissions/permission-labels.ts`, in each
      language. A test compares the two files.
    - Add the route `settings/permissions` to each of your tests that renders the root layout.
    - Without a web app, the backend's `manageUrl` needs an https address on your domain that opens the app. The section
      "Permissions page" in `mobile/README.md` says how.
39. Products with traces: a rejected trace line now ends with the reason, for example `rejected at line 2: hi is 7 in the
    trace, the model expects 1`. A spec that compares through `Logged` or `HasKeys` gets it without a change. Look at a
    spec in these cases:
    - It defines an operator with the name `LoggedIn` or `Chosen`. The shared library has both names now.
    - It uses TLC register 2, or calls `Logged` before `TraceCursorInit`.
    - A script of yours reads the tuple `<<"trace schema error", n, problem>>`, which is the string
      `"trace schema error n: problem"` now, or expects a verdict to end after the line number.
40. Web apps with a backend and sign-in: add the page for connected assistants and API tokens at
    `/settings/permissions`.
    - Copy `web/src/permissions/`, `web/src/text-field.tsx`, `web/e2e/qa-permissions.ts`,
      `web/e2e/explore/permission-stubs.test.ts` and `web/e2e/tests/permissions.spec.ts`. If you still have the dialog
      example, its `ValidatedField` in `web/src/accessible-dialog.tsx` can go: use `TextField` without `id`.
    - Merge the changes in `web/src/App.tsx`, `web/src/app-hooks.ts` (`useLocationSearch` also returns the path),
      `web/src/routes.ts` and its test, `web/src/settings/settings-page.tsx` and its test, `web/e2e/qa.config.ts`,
      `web/e2e/navigation-back.json`, and the specs `qa-api-failure`, `qa-keyboard` and `qa-back`.
    - Give each permission in `backend/permissions.json` a text in `web/src/permissions/permission-labels.ts`, in each
      language. A test compares the two files.
    - The settings page has a new section. Record its screenshots again with `web/scripts/screenshots.sh --update`.
41. Mobile apps with accounts that plan local notifications: use `createAccountReminders` from
    `@baukit/notifications-core` with `removeExpoNotifications` from `@baukit/notifications-expo`. Without it the
    reminders of an account stay on the phone after a sign-out, and the next account sees them.
    - Connect it as the section "Reminders of one account" in the README of `@baukit/notifications-core` shows, and
      delete your own module for this.
    - Call `removeAll()` before the sign-out deletes the session, and plan every reminder inside
      `startRefresh().plan(...)`.
    - With a new storage key the first start removes all reminders once. Refresh them after the account opens.
42. Optional, for a large backend whose API handlers are generic over the ports: wrap them where you register them,
    `get(erased(list::<P>)).post(erased(create::<P>))` with `use baukit_http::erased;`. With a route macro of your own,
    change the macro.
    - Time `cargo test --no-run` after a changed function in the API crate, before and after. Keep the change if it
      helps. A backend with few routes gains nothing.
    - Answers and the OpenAPI document stay the same. The guide [names the
      cost](../guide/backend.md#hide-the-type-of-each-handler).
43. Mobile apps with a backend and sign-in: add the page that shows what happened in the account at
    `/settings/activity`. It needs `GET /me/activity` in the backend.
    - Copy `mobile/app/settings/activity.tsx`, `mobile/src/activity/`, `mobile/src/test/activity-api.ts`,
      `mobile/src/test/permissions-api.ts`, `mobile/src/permissions/account-page.tsx` and
      `mobile/src/permissions/permissions-page.tsx`.
    - Merge the changes in `mobile/src/permissions/connections-settings.tsx`, `mobile/app/_layout.tsx`,
      `mobile/src/routes.ts`, `mobile/src/localization/i18n.ts` and `mobile/.maestro/`.
    - Give each code in `backend/activity-actions.json` a text in each language and a kind in
      `mobile/src/activity/action-labels.ts`. A test compares the two files. A kind holds at most 32 codes.
    - Add `settings/activity` to the page map of each test that renders the root layout.
    - The page adds no native module. An app that has the permissions page can get it over the air.
44. If you use the strict quality profile, copy `scripts/gate_results.py`. `BAUKIT_CLI_TARGET_DIR` for the whole
    gate no longer keeps every remote step on this machine.
45. Optional, for apps in more than one language: let the gate find texts that nobody translated.
    - Add `[localization]` with `locales` and `catalogs` to `baukit-check.toml`. The
      [check settings](../guide/check-settings.md#localization) have an example. Run `baukit check localization`.
      Each language needs the plural forms of its own. Spanish, French, Italian and Portuguese need `_many` beside
      `_one` and `_other`, and Japanese has only `_other`. A Russian `_one` without `{{count}}` is a finding, because
      it also stands for 21.
    - Pass `localized: true` to `webApp`, `mobileApp` or `extension` in `eslint.config.js`, then run the lint. Put brand
      names into `allowedText`.
46. Backend products: database errors no longer show values of a row in the log lines of `baukit-auth`,
    `baukit-data-subject`, `baukit-mcp`, `baukit-ops`, `baukit-suite` and the PostgreSQL stores beside them. The lines
    name the SQLSTATE, the table and the constraint.
    - Change log searches and alerts for `activity feed unavailable`, `consent store unavailable`,
      `the grant of an OAuth client could not be read` and `a credential could not be read again`. They need the text
      `request answered as unavailable`, for MCP `MCP answered as unavailable`.
    - `ClientGrantStoreError::new` and `GrantOwnerError::new` take an error, a `String` or a `&str`. Pass the error of
      your store itself, so that the log line has its cause. Both types lost `PartialEq` and `Eq`.
    - `GrantDenial::Unavailable` holds the cause. Its response writes the log line. Code that matches on it and answers
      in another way has to log the cause.
    - In your own log lines use `baukit_core::error_text::error_without_values` instead of `%error` for an error that
      can come from the database. `baukit_test::rejected_value_error` and `assert_failure_logged_once` test it.
47. Products that sync: the conformance suite of `@baukit/sync-client` has the case "an edit and a pulled row with the
    same time end as one row on both devices". It fails when a pulled row with the time of a waiting edit replaces that
    edit. Keep the edit until the server has answered its push, or move it to a later time.
48. Products with golden traces only: the gate step `model-traces` checks `models/<Name>/traces` now also when the
    product has no trace spec of its own. Copy `scripts/quality-gate.sh`.
49. If you use the strict quality profile, copy `scripts/quality-gate.sh`. The gate tries up to five times within about
    a minute to clone baukit, and fails at once with the name of the tag when that tag does not exist.
    - Folders named `v<version>.tmp.*` that earlier stopped gates left in
      `${XDG_CACHE_HOME:-$HOME/.cache}/baukit/checkouts` stay. Delete them once, while no gate runs.
    - `cached_baukit_checkout` sets `baukit_root` and prints nothing. Change your own calls of the form
      `x=$(cached_baukit_checkout ...)`.
50. Web apps with sign-in: when another tab signs in as someone else, the organization of the account before and its
    notice that the session cannot be loaded go at once. Copy `web/src/auth-session.ts` and `web/src/App.test.tsx`. If
    you changed `auth-session.ts`, keep state that belongs to one account in `useAccountState(load.account, initial)`,
    and pass `load.request` to the API call.
51. Mobile apps with sign-in: someone who signs out and in again with the same account no longer sees the old profile
    or error until the server answers. Copy `mobile/src/server-profile.ts` and `mobile/src/server-profile.test.tsx`.
52. `ApiError`, `HttpError` and `SuiteFailure` have `retryAfterMs`, the whole wait that `Retry-After` names for a 429 or
    503, also above `maxRetryAfterMs`. It is absent without a usable header. Remove code that reads the header itself.
53. The ESLint rule `baukit/no-missing-device-crypto` accepts `uuid` calls that pass their own `random` or `rng`, and
    `v1ToV6` and `v6ToV1`. Remove suppressions for them.
54. Products with a Keycloak theme: copy `keycloak-theme.browser.mjs`, `keycloak-theme-product.mjs`,
    `keycloak-theme-realm.mjs`, `keycloak-theme-registration.mjs`, `keycloak-theme-focus.browser.mjs` and
    `tests/keycloak_theme_product.test.mjs` to `scripts/`, then run `make keycloak-theme-browser-test`. Strict products
    also copy `scripts/test-inventory.toml`.
    - In a realm with `verifyEmail`, Keycloak asks for the password only after the address is confirmed. The test reads
      that from the realm now. Drop a changed copy that removes the password fields from the list.
    - The test fails when a control shows two focus rings, or none in forced colors. If your theme draws a ring around
      the field and sets only `outline-color: transparent` on the input, Chrome still draws its own line. Set
      `outline: 3px solid transparent` on `.pf-v5-c-form-control > :is(input, select, textarea):focus-visible`. Do not
      use `outline: none` with a `box-shadow` ring, because forced colors remove the shadow.
    - The test leaves the languages of the realm as they were. A dev realm on which the old test ran keeps
      `defaultLocale` `en` and `supportedLocales` `en` and `de`. Remove them once if the realm has no languages of its
      own.
55. Mobile apps: the Maestro flows launch with `stopApp: false` next to `clearState: true`, because `clearState` already
    ends the app. On iOS the second stop could wait 60 seconds for a process that was gone and then fail the flow.
    - Copy `back-flow.mjs`, `back-flow.test.mjs`, `screens-flow.mjs` and `qa/maestro-lint.py` in `mobile/scripts/`, then
      run `pnpm run back-flow` and `pnpm run screens` in `mobile/`.
    - Add `stopApp: false` to each of your own flows that launches with `clearState: true`. `maestro-lint.sh` reports a
      flow without it.
56. Backends with sign-in: people can create API tokens and manage connected OAuth clients.
    - If you have your own token table or already an `api_tokens`, keep it and don't copy `0032`.
      `0034_credential_owners.sql` refers to `user_identities` and `api_tokens`, so write your own foreign keys to your
      owner table. The same holds for an app that has `api_tokens` but no `user_identities`: leave the migration out
      and add both keys with your owner table and its ID column. If no OAuth client of others connects to your product,
      you need neither `0033` nor `auth.manage_url`.
    - `0034_credential_owners.sql` fails when a row of `api_tokens` has no expiry. If you keep such tokens for machines,
      leave the constraint `api_tokens_expires_at_set` out.
    - Copy the migrations `0032_baukit_auth_api_tokens.sql`, `0033_baukit_auth_client_grants.sql` and
      `0034_credential_owners.sql` under your next free numbers. Tokens and grants belong to `user_identities`, so they
      go with that row. The platform migration of a new product has a later number now. Keep your own file and its path
      in `baukit.toml`.
    - Copy `credentials.rs` in the `-api`, `-bin` and `-postgres` crates and `erasure.rs` in `-postgres`. Merge
      `access.rs`, `export.rs`, `lib.rs`, `compose.rs`, `permissions.rs`, `rate_limits.rs` and `bin/api.rs`.
    - Set `auth.manage_url` in every environment except local. The API does not start without it. It is the page where
      a person changes a grant, `<web origin>/settings/permissions`. A product with only a phone app needs an https
      address on its domain that opens the app on that page. A custom scheme is refused.
    - The write methods of your repositories take the `Caller` and call `recheck` after your own statements and before
      an audit entry. A job that a request asked for stores `Requester` and calls `recheck_credential` in its own
      transaction. The payload of the item job has the new field `requested_by`. Drain the old jobs before the upgrade.
    - `PostgresProfileErasure::new` takes the audit log. Use `profile_erasure(pool)`. It withdraws consents with
      `withdraw_and_erase_consents`. Step 22 has the order of its locks. Keep it when you add tables.
    - `router(..)` takes the access table, `ApiDependencies.auth` is an `Arc`, and `protect_routes` takes the grant
      check. A router nested under a prefix needs access rules with that prefix.
    - `/me/export` has the categories `api_tokens` and `agent_grants`. Merge `data-inventory.toml` and the rows A-15 to
      A-20 of `docs/threat-model.md`, and copy `tests/credentials.rs`.
    - Regenerate `openapi.json` and `openapi.d.ts`.
    - Run `baukit compliance render` again. In Google Play's data safety form, "Other user-generated content" gets the
      purpose "Account management", because a person names a token or a connected client.
57. Code that uses `baukit-auth` or `baukit-test` directly:
    - `list_for_owner` of an API token store takes the time as second argument and returns at most 200 tokens, active
      ones first. `ApiTokenVerifier` has a type parameter for the resolver of the subject.
    - `PostgresApiTokenStore::with_audit_events` commits the entry with the change. Remove `with_audit_events` from the
      `ApiTokenService` then, or each change has two entries.
    - `assert_access_table` probes with an API token, so its router keeps the layer `check_client_grant`.
58. Mobile apps with sign-in, and strict products with trace models:
    - Copy `mobile/src/page-of-one-account.tsx` and its test. This matters if your app starts its shell anew for each
      account, for example with a `key`. A page with parameters stayed open for the next account.
    - Copy `scripts/quality-gate.sh`, `docs/quality-gate.md` and `docs/openapi-drift.md`. If a paired model test imports
      a package of your own workspace, add a step that builds it to `scripts/quality-gate.local.sh` and set
      `export model_traces_after=<step>`. The example is in `docs/quality-gate.md`.
    - Run `make openapi` after each route change. `rust-tests` fails on an old `backend/openapi.json`, the `openapi`
      step does not.
    - If your app has its own preference repository from before 0.52.0, run its `upsert` calls one after another, as
      `RecordPreferenceRepository` in `mobile/src/app-preferences.ts` does. Otherwise one of two changes made at once
      is lost.
    - If your data inventory has a personal column named `state`, copy `mobile/src/local-data-failure.ts` and
      `mobile/src/failure-report.ts`. The lint rule for personal data reports the old files.
59. Test fixtures with other Node versions, and traced tests with an app role:
    - Copy `scripts/rust-toolchain-pin.test.py`. If test fixtures of your app pin other Node or corepack versions, name
      their folders under `[quality]` in `baukit.toml`, for example
      `pin_fixtures = ["backend/tests/fixtures/old-app"]`. The check fails for a folder that does not exist, or that
      names no version and holds no broken `package.json`.
    - In the `Cargo.toml` of the bin crate, add `"baukit-test/trace-validation"` to the feature `trace-validation`. A
      traced test with an app role then finds the table `baukit_trace_events`. Remove code in your tests that creates
      the table or grants `CREATE` for it.
60. Database errors in the lines of the worker, the audit check and the rate limiter show the SQLSTATE, table and
    constraint, and no longer PostgreSQL's message:
    - Log searches and alerts that match the message must match the SQLSTATE, for example `SQLSTATE 22P02`.
    - Code that compares the text of `StoreError::Database` matches its source instead.
    - If you have a rate-limit store of your own on PostgreSQL, turn on the feature `sqlx-postgres` of `baukit-core`.
    - Platform backends without sign-in: add `baukit-core = { workspace = true, features = ["sqlx-postgres"] }` to
      `crates/<app>-postgres/Cargo.toml`, and copy `storage` from `src/platform.rs` of that crate. Copy
      `REJECT_REPORTS` and the test `a_failed_erasure_write_logs_its_cause_once_and_no_value_of_the_row` from
      `platform_integration.rs`.
    - A job handler that turns an error into a code loses the cause. Replace
      `.map_err(|_| JobError::retryable("code"))` with
      `.map_err(|error| JobError::retryable("code").log_cause(&error))`, unless the code below already logs the error.
    - Products with a worker: take over the changes in `crates/<app>-worker/src/lib.rs`. The new tests in
      `backend/tests/worker_integration.rs` also need
      `baukit-jobs = { workspace = true, features = ["test-support"] }` under `[dev-dependencies]` of
      `crates/<app>-bin/Cargo.toml`.
61. Web and mobile web apps with sign-in: a tab deletes the data of an account that another tab erased, also when the
    news arrives after the next sign-in. A late sign-out from a tab with an older version no longer ends the new session.
    - Copy `web/src/sign-in/provider-client.ts`, or `mobile/src/sign-in/browser-client.ts` in a mobile web app.
    - If you create the `BrowserSessionClient` yourself, call `client.onOtherProfileErased(otherErasures.report)` once
      when you create it. `otherErasures` is the `ErasedProfileReports` that you pass to `useSessionPersistence`. If you
      call the lifecycle yourself, call `lifecycle.handleAccountErased(erased)`.
    - A handler of your own deletes the data of the named profile and nothing else. It never ends the session and never
      touches the open partition. It can run more than once for one profile.
    - A message without `profileId` and `account` does not reach the handler. The data stays on the device, because it
      can belong to someone else, and the next sign-in does not delete it either. So name the profile where the erasure
      starts: pass `erased` to `clearSession({ reason: 'profile_erased', erased })` and `profileId` to `deleteProfile`,
      and put `erased` into the events of a phone client of your own. `purgeSignedOutPartitions({ unusedForMs })` deletes
      what is left over after an age that you choose. It needs the hook `countUnsentChanges`.
    - `browserSessionEnvironment()` of `@baukit/auth-web` replaces a copy of the environment in your code.
    - Code that uses `ServerProfileSession` itself: the state can have `profileId` and `profile` together with a lasting
      `error`. Close the local data only when `profileId` is missing.
    - Apps with a service worker: build it again with `pnpm build:sw`. Code that calls the fetch listener with an object
      of its own must pass `waitUntil`.
62. Strict products with a backend: a mutation run drops the databases of stopped tests, and it tests mutants that leave
    a variable or an import unused.
    - Copy `backend/.cargo/mutants.toml` and keep your own excludes. Copy `scripts/shared_postgres.py`,
      `scripts/mutants_cargo.py`, `scripts/mutants_build.py`, `scripts/caught_mutants.py`, `scripts/mutants.py`,
      `scripts/mutants.test.py` and `docs/quality-gate.md`. Run `baukit check agent-docs --fix`.
    - A catch whose check ran out of time is no longer confirmed by the next run, which has fresh servers. The mutant is
      tested again. If a run with 0.52.0 printed "first confirming what an earlier run caught", its verdicts can hold a
      false catch. You need not delete them: every changed file makes all mutants due again, and so does this upgrade.
    - Copy `caught_mutants.py` and `mutants.test.py` together. Tests that nextest stopped after the first failure no longer
      confirm a catch. Expect survivors where an old verdict said caught.
    - `cap_lints = true` turns denied warnings into plain ones, only in the builds of mutants. With `warnings = "deny"`
      in the workspace such a mutant did not build before and got no test. The lint steps still fail on every warning.
      The next runs can report survivors that no run named before. Write a test for each.
    - The first run builds the dependencies once more. Run `python3 scripts/mutants.py build` once on each host that
      runs the gate.
    - Run `baukit doctor`. It fails when `mutants_first` under `[quality]` names a path that is no file under
      `backend/`, when `[quality.mutants_budget_seconds]` has another key than `build`, `first_run` and `later` or a
      value that is no integer above 0, and when an entry of `[quality.mutants_fixtures]` is no array of strings that
      starts with a program. Write `["python3", "fixtures.py"]`, not `"python3 fixtures.py"`.
63. Products with a `mutant` in `models/verify.toml`: `baukit models verify --mutants` first runs each paired test
    without a mutant, and only a rejected trace counts as a catch.
    - Run `sh scripts/quality-gate.sh --step model-mutants` once. It must end with `(rejected)` for every mutant.
    - "without a mutant" in an error: repair the paired test or its recorder. It may have left out a state key all along
      while every mutant looked caught.
    - "the mutant damaged the recording": plant a bug that changes what the code does and leaves each logged line
      complete.
64. Mobile products with sign-in: a wrong device clock no longer makes the app renew its token in a loop.
    - In `mobile/src/auth.ts` take `issuedAt` and `expiresAt` from the session and pass both to `scheduleTokenRenewal`.
      Without `issuedAt` the code still compiles, but the first attempt waits at least 10 seconds from the call, also
      for a session that has already expired.
    - With a web build of the mobile app, copy `mobile/src/sign-in/browser-client.ts`.
    - Clerk products with a mobile app: copy `mobile/src/sign-in/production.test.tsx`. The adapter reads
      `signedInSessions` of Clerk's client now, and the old test double has none. If you wrote your own stand-in for
      `@clerk/expo`, add `signedInSessions: []` to the `client` that `getClerkInstance()` returns. Without it, the
      adapter treats each later load as failed, so a test in which the first load fails never signs in.
    - `expiresAt` of a Clerk or WorkOS session is now a time of the device clock. For the time of the server, read
      `tokenTiming(token).expiresAt`.
    - A test that expects a renewal at once needs an `issuedAt` at least 10 seconds in the past.
65. Strict products: the gate removes `DISPLAY` and `WAYLAND_DISPLAY` from every step except the Android ones. Headless
    Chromium draws no frame on a stalled Wayland display, so animations stop and screenshots time out.
    - Copy `scripts/quality-gate.sh`. With a web app, also copy `web/scripts/ui-explore.mjs` and its test.
    - If a gate step of your own needs a display, add it to the `case` in `run_counted_step`.
    - A browser you start by hand still sees the display.
66. Clerk products with a web app or a web build of the mobile app: the policy allows `blob:` in `worker-src`. Clerk's
    browser SDK runs its timers in such a worker. While the policy blocks it, the SDK refreshes the session once after
    the page loads and never again. [Clerk's guide](https://clerk.com/docs/guides/secure/best-practices/csp-headers)
    asks for the same.
    - Mobile web build: copy `mobile/scripts/csp.mjs` and its test.
    - Web app: copy `web/csp/vite-plugin.ts` and its test, and set `blobWorkers: true` in `web/vite.config.ts`.
    - A web app that sets `PAYMENT_PROVIDER` in `web/csp/origins.ts` keeps `worker-src 'self'` on all its pages, also
      with `blobWorkers`. The SDK then gets a new token only when the app asks for one.
67. Mobile products: a build no longer takes modules with old `EXPO_PUBLIC_*` values or an old app config from Metro's
    cache.
    - Copy `mobile/metro.config.js` and `mobile/scripts/variant-environment.test.mjs`.
    - You need not empty the cache. The first build afterwards takes longer, because it starts a new one.
68. Strict products: the gate step `test-inventory` finds Rust test files that a `mod` line inside an inline module
    such as `mod tests { }` loads, also with `#[path]`. Before, it called some of them orphans.
    - Copy `scripts/test-inventory.py` and `scripts/test-inventory.test.py`, then run
      `sh scripts/quality-gate.sh --step test-inventory`.
    - The step looks for a module only in the folder where Rust looks. It now reports a test file with the right name
      in the wrong folder, which nothing compiles. Move it to the right folder, or delete it.
    - If you listed a file as `[[not_run]]` in `scripts/test-inventory.local.toml` because of the old fault, remove the
      entry. The step fails on an entry whose files all run.
    - The step stops with an error on an inline module whose folder comes from `#[cfg_attr(..., path = "...")]`. Write a
      plain `#[path]` there.
69. Mobile products: a QA run that is stopped right after Maestro started lets Maestro finish. Before, the stop could
    end the process that writes Maestro's log, and Maestro then died at its next line of output, before it had closed
    its session. A run also waits until Maestro's last lines are in the log before it ends the process that writes them.
    Copy `mobile/scripts/qa/run-maestro.sh`. If you changed the script, take over `start_maestro`,
    `await_maestro_group`, `stop_maestro`, the line in `log_output` that writes `$maestro_log.ready`, and
    `run_maestro_once`.
70. Backends with sign-in: the template has the activity feed of steps 14, 31 and 34, so users see what happened in
    their account at `GET /me/activity`. MCP tool calls now run behind the erasure fence. Follow this step instead of the
    three if you have no feed yet.
    - Copy the migration `0035_baukit_activity.sql` under your next free number. The platform migration of a new product
      is `0036_platform.sql` now. Keep your own file and its path in `baukit.toml`.
    - Copy `account_scope.rs` and `activity.rs` in the `-api` crate, `activity.rs` in `-bin` and `-ports`, and
      `activity.rs` and `feed_scopes.rs` in `-postgres`. Merge `lib.rs` and `Cargo.toml` of these crates, `access.rs`,
      `export.rs`, `browser_session.rs`, `credentials.rs`, `erasure.rs`, `compose.rs`, `maintenance.rs`, `bin/api.rs` and
      `bin/openapi.rs`.
    - `ApiPorts` has the new types `Activity` and `ActivityLabels`, `Users` must implement `GrantOwner`, and `ApiState`
      has the field `activity`. `account_layers` stays, the function `erasure_fence` is gone.
    - `PostgresProfileErasure::new` takes the plain audit log and the feed. Give it no `FeedAuditEvents`, or a withdrawn
      consent creates the feed again. Delete the feed after the credentials and before the account row.
    - Add `activity_purges` to the maintenance run. `baukit check maintenance` fails without it.
    - Begin every write with `baukit_erasure::begin_fenced_write`, also one that calls `recheck`. A write that starts with
      `pool.begin()` can deadlock with an erasure.
    - Give each write of your own a value in an enum like `ItemActivity`, and record it in the transaction of the write.
      Add the labels of a new kind of target to `ProductActivityLabels`, and read them with the owner in the WHERE clause.
    - MCP: copy `account_tools.rs` and merge `lib.rs` of the `-mcp` crate. `services(..)` takes `account_scopes()` of the
      API state as second argument. `exported_services()` describes the same tools without an account, and
      `tool_drift.rs` compares with it. Resources and prompts that read data of an account need `AccountScopes::run`
      around them. Work that a tool starts on another task has no fence.
    - Merge the activity entries of `data-inventory.toml` and the rows A-21 to A-23 and C-04 of `docs/threat-model.md`.
      Copy `tests/activity.rs`, `tests/mcp_account_scope.rs` and `tests/support/world.rs`.
    - Run `make openapi`, which also writes `backend/activity-actions.json`. Generate `openapi.d.ts` again and run
      `baukit compliance render`.
71. Web apps: the axe scan measures the contrast of text inside an `<svg>`, such as the labels of a chart. Before, it
    failed on every such text.
    - Copy `web/e2e/tests/qa.ts`, `svg-text-contrast.ts` and `qa-svg-contrast.spec.ts`, and remove your own exceptions
      for charts. `baukit doctor` requires `web/e2e/tests/svg-text-contrast.ts` in every web app.
    - A label needs 4.5:1, or 3:1 from 24 px, or from 18.66 px in bold, at its size on the screen. Over several plain
      colors the lowest contrast counts.
    - A label on a gradient, a pattern or an image, or with opacity, a filter, a blend mode or an outline of another
      color, fails with the reason. Give it a plain opaque shape behind it.
    - If the text of a chart sticks out of its SVG, give the container padding. Otherwise WebKit reports the text as out
      of reach.
    - The scan doesn't wait for a chart. A page with charts pins the clock and waits for its charts itself.
72. Web apps: the browser draws selects, checkboxes and the clear button of a search field dark in the dark look.
    Before, WebKit showed the text of a select in white on light gray. Copy the two `color-scheme` lines and the rule
    `.text-link + .muted` from `web/src/styles.css`, and `showLook` from `web/e2e/tests/qa.ts`. Then run
    `pnpm test:screenshots:update` and look at each changed picture. The labels of the bottom bar are 1 px lower, and
    some texts moved by less than a pixel.
73. Web apps with a backend and sign-in, optional: the page `/settings/activity` shows what happened in the account, by
    whom, and with which assistant or API token. It needs `GET /me/activity` of step 70.
    - Copy `web/src/activity/`, `account-page.tsx`, `account-pages.tsx` and `permissions-page.tsx` in
      `web/src/permissions/`, and the tests and `test-api.ts` in that folder.
    - Merge `web/src/App.tsx`, `web/src/routes.ts`, `web/src/routes.test.ts` and
      `web/src/permissions/connections-settings.tsx`.
    - Copy `web/e2e/qa-account-pages.ts`, `qa-activity.ts`, `tests/activity.spec.ts`, `tests/stored.ts`,
      `tests/permissions.spec.ts` and `tests/qa-auth-isolation.spec.ts`. Merge `qa.config.ts` and `navigation-back.json`.
    - If your app has `web/e2e/stack`, copy `activity.spec.ts` into it. It creates an API token, writes an item with it
      and expects both on the activity page. Use the texts of your own records in it.
    - Give each code of `backend/activity-actions.json` a kind and a text in each language in
      `web/src/activity/action-labels.ts`. `action-labels.test.ts` fails when one is missing.
    - Record the screenshots of the settings page again.
    - Do not store the entries, put the filters into the address, or send either to analytics.
74. Backends with sign-in: a change of an API token or a client grant that waited behind `DELETE /me` answered 503, so
    the client tried again. It has to answer 401 `profile_erased`.
    - In `credentials.rs` of the `-api` crate, `token_error` and `grant_error` start with
      `if is_profile_erased(&error) { return ErasureError::ProfileErased.into(); }`. A route of your own that calls
      these stores asks `baukit_erasure::is_profile_erased` too.
    - In `credentials.rs` of the `-postgres` crate, `subject_of` uses `fetch_optional` and returns
      `ApiTokenStoreError::internal(ErasureError::ProfileErased)` when the account row is missing.
    - In `erasure.rs` of the `-postgres` crate, replace `.map_err(|error| sqlx::Error::Protocol(error.to_string()))` with
      `.map_err(into_sqlx_error)` from `baukit_core::error_text`, so that the log names why an erasure failed. Search
      your own code for `Protocol(error.to_string())` and replace it the same way.
    - In `lib.rs` of the `-api` crate, map `RepositoryError::ProfileErased` to `ErasureError::ProfileErased.into()`, so
      that the answer has the header `WWW-Authenticate`. Do the same where your own code builds this 401 by hand.
    - `GrantCheck` calls your `GrantOwner::owner_of` a second time when the grant store fails. Return `Ok(None)` for an
      erased account, as the template does. A test fake that allows only one lookup needs a change.
75. Web apps that call `startScrollHistory()`: Back, Forward and reload also return to the old position when the app shows
    a short screen between two tall ones, or takes longer than 5 seconds to load. The template has nothing to copy.
    - Remove your own workaround for this, if you have one.
    - The app root has to grow with its content. With a fixed `height: 100%` on `html`, `body` and the app root, a page
      that takes longer than 5 seconds to load can still lose the position. Use `min-height` there.
    - If a screen always opens at the top or at its heading, such as a first-run wizard, call `stopScrollRestore()` from
      `@baukit/navigation` right before its own scroll. Otherwise the old position can win after a reload.
    - Don't repeat `window.scrollTo(0, 0)` in the next frame on a screen that scrolls to its heading. The second call
      can come after the scroll to the heading.
    - If your app scrolls up itself right after it renders, before the user acts, the restored position wins up to twice
      for each visit. Call `stopScrollRestore()` first if your position should win.
76. Backends: `ApiError::unauthenticated()` and `ApiError::unauthorized()` send `WWW-Authenticate: Bearer`.
    - Remove code that adds this header to them with `append`, because the answer would have two values. `insert` and
      `with_header` replace the value and can stay.
    - Where a route takes other credentials than a Bearer token, set its own challenge with
      `.with_header(WWW_AUTHENTICATE, ...)`.
    - Update tests that expect a 401 of these constructors without the header.
77. Web and mobile apps: tests that open a server of their own on a random port.
    - Copy `web/scripts/ui-explore.mjs` and `web/scripts/ui-explore.test.mjs`.
    - Search your tests for `listen(0`. A server that listens on `127.0.0.1` needs `http://127.0.0.1:PORT` as its URL. With
      `localhost` the browser asks `::1` first, where another program can hold the same port. `listen(0, 'localhost')` has
      the same fault. Service workers also run on `http://127.0.0.1`.
    - Mobile apps with sign-in: don't open a Maestro flow that signs in with `runFlow` behind long flows. All flows of one
      file share a session token that lasts 300 seconds. Let `run-maestro.sh` start it as a file of its own.
78. Mobile apps: copy `mobile/.maestro/shared/open-screen.yaml` and keep the app scheme in `openLink`.
    - Search your own flows for `assertNotVisible` and `notVisible` with a text. Maestro compares the pattern with the whole
      text of an element, so `assertNotVisible: Something went wrong` passes while the screen shows "Something went wrong.
      Try again.". Write `.*Something went wrong.*`. The dot also matches a line break.
    - A flow that fails after this change has found an error text that the old check missed.
79. Web and mobile apps: set `node-forge@1: 1.5.0`, `minimatch@10: 11.0.30` and `minimatch@11: 11.0.30` under
    `overrides` in `web/pnpm-workspace.yaml` and `mobile/pnpm-workspace.yaml`, then run `corepack pnpm install` in
    both folders. `osv` reports GHSA-4f24-j528-49r3 for every older node-forge and GHSA-p9q2-3w37-w9wr for minimatch
    11 before 11.0.25. If your own code calls node-forge, read its changelog first: 1.5.0 rejects malformed PEM text
    that 1.4.4 skipped.
80. Backend: copy `backend/scripts/mutants.py` and `backend/scripts/mutants.test.py`. The builds of cargo-mutants now keep
    to `CARGO_BUILD_JOBS`.
    - Strict, with `[gate.remote]`: copy `scripts/gate.py`, `scripts/gate_remote.py`, `scripts/gate_remote_host.py`,
      `scripts/gate_timing.py`, `scripts/gate_remote.test.py` and `docs/gate-remote-hosts.md`. A build that the kernel stops
      for its memory runs again with half the cargo jobs.
    - Remove `workers = 5` from `[gate.remote.STEP]` when no crate of the product is large. `memory-gib = 8` gives 5 jobs
      anyway.
    - Run the gate and look for "ran again" at its end. Measure the build of a step named there as "Memory of a build" in
      `docs/gate-remote-hosts.md` describes, and set `workers` and `memory-gib`. The `mutants` build of a crate whose
      `rustc` needs 7 GiB passed with `workers = 2` and `memory-gib = 10`.
    - A file that another gate step removes while the mutation run copies the repository is left out. Before, the run
      stopped with `FileNotFoundError`. Put the temporary files of your own steps into `.gitignore`: a file that comes
      or goes during a mutation run makes the run discard its results.
81. Web apps: copy `web/e2e/tests/qa-back.spec.ts`. The test waits until a page has no running `fetch`, XHR or script
    request before it notes the headings.
    - If it fails with "the page waits for no request" or with a list of addresses that grew, the page has a request that
      never ends, or one that repeats more often than every 500 ms.
    - Give a stream or a long poll a stub in `apiStubs` of `web/e2e/qa.config.ts` that ends, and let a page poll less
      often. An `EventSource` doesn't count.
82. Backends: `err` on `#[tracing::instrument]` logs the text of the error, and the text of a `sqlx::Error` can repeat a
    value of a row.
    - With sign-in: move the body of `erase` in `crates/<app>-postgres/src/erasure.rs` into a method without a span, and
      end `erase` with `.map_err(sqlx_error_without_values)` from `baukit_core::error_text`, as the template does.
    - Do the same with every method of yours that has a span with `err` and returns a `sqlx::Error`. Callers match on the
      variant, `code()`, `table()` and `constraint()` as before. Code that reads `message()` has to use one of these.
    - Code that prints a `PayloadError` of `baukit-suite` no longer gets the event type or the key in the text. Read them
      from the variant.

## Upgrading 0.51.4 to 0.52.0

Start with the pins: bump them, install the 0.52.0 CLI and skills, and [copy the template-owned
files](../guide/upgrading.md#copy-the-template-owned-files) in one commit. `baukit check` fails until they match.
`.baukit/template-files.toml` lists them. Most are in `scripts/`, `web/scripts/`, `mobile/scripts/`,
`web/e2e/explore/` and `.github/workflows/`. Where a step below asks you to copy one of them, that commit already did
it. The step then matters only if you keep a changed copy.

After the bump, run the steps that release branches often miss before you start the full gate:
`sh scripts/quality-gate.sh --only ts-duplicates,ts-unused,web-service-worker`. An app without `web/` calls the last one
`mobile-service-worker`. It fails when the tracked `baukit-pwa-worker.js` comes from an older release. Then run
`build:sw` in `web` and `mobile` and commit the file.

1. [histogram-buckets.md](histogram-buckets.md): give product histograms their buckets, and move queries from
   the `quantile` label of the `mcp_*` histograms to `_bucket`.
   Follow [egress-host-names.md](egress-host-names.md) too. A trace shows the host of an outbound request only when the
   options of the client list it, and `user-chosen` otherwise. `RUST_LOG=debug` no longer shows the debug lines of
   the HTTP and TLS libraries.
2. Clusters that load the observability packs: burn-rate alerts also need a minimum of bad requests, 5 for the
   fast and slow pairs and 25 for the tickets. Load the recording rules together with the alerts, which read
   the new `baukit:http_requests_5xx:increase1h`, `increase6h`, `increase3d`,
   `baukit:http_requests_over_target:increase3d` and `baukit:traefik_service_requests_5xx:increase1h`.
3. Bare metal servers: copy `audit-log-maxbackup=60` from `deploy/platform/k3s/baremetal/config.yaml` and
   check that `/var/log/kubernetes/audit` has 6.4 GB free. Then restart k3s, one server at a time.
4. `baukit check` has a new check, `protocols`. It fails on a table, web lock or channel that coordinates
   several processes or tabs and has no entry in `models/protocols.toml`. If it finds more than you can fix with
   the bump, start on `report` in `baukit-check.toml`, which prints the findings as notes:

   ```toml
   [protocols]
   level = "report"
   level-reason = "First run after the bump to 0.52.0, the findings are in issue 42."
   ```

   Then add the entries, or a waiver with a reason where a finding is false, and delete both lines. To enforce
   one finished rule earlier, set `[protocols.rules] proto-register = { level = "enforce" }`.
   [Settings of `baukit check`](../guide/check-settings.md) has every key.

   For a table with a lease you need no model of your own. Set `model = "baukit:Lease"`, implement
   `baukit_test::protocol::LeaseStore` for the table and call `lease_conformance` in the test you name.
   [Lease tables](../guide/lease-tables.md) has a complete example. When the test fails, fix the store: it
   found a write that a worker without the lease can still make.
5. Products with a trace spec under `models/`: every `state` key of an event is required now. Move the keys the
   code cannot always log to `optional`. See [trace-state-keys.md](trace-state-keys.md).
6. `baukit check` is stricter about `baukit-check.toml`. Look for these in yours:
   - `adapter-crates = ["shop-bank-client"]` under `[patterns]` is a config error. Write a table with the reason
     for each crate:

     ```toml
     [patterns.adapter-crates]
     shop-bank-client = "Signs each request with the time, as the bank asks."
     ```

     Leave out a crate that `rust-ambient-time-rng` does not report without the entry.
   - `max-lines` above 400 under `[docs]` needs `max-lines-reason = "..."` next to it.
   - A name under `[suppressions.max]` that is no kind of suppression is a config error, which lists the kinds.
   - An entry in `[file_size.allowlist]` for a file without a limit, such as a test or generated code, is a
     finding. Delete it.
7. `baukit check test-programs` fails on a Rust file under `tests/` that Cargo never compiles. This happens when a
   crate has `autotests = false`, or the file lies in a subdirectory, and no `mod` line names it. Add the line to
   `backend/tests/main.rs` or the `mod.rs` beside the file, then run the tests in it, because nothing ran them
   before. Delete the file if another test covers the same behaviour.
   A product without a worker deletes `backend/tests/support/outbound_job.rs`, which only the worker tests use.
8. [overflow-checks.md](overflow-checks.md): set `overflow-checks = true` for release builds, add `overflow` to
   the `baukit check` lists, and copy the supervised erasure tasks. Panics now have a metric, an alert and a
   log line with the source line.

   The check also fails on a file under `src/` that no target reaches. It is dead code: delete it, or add the
   `mod` line if the crate should have it. For a file that only the build script reads, name it in the script
   from `src/` on, such as `"src/schema.rs"`.
9. `baukit check protocols` allows no entry without a `model` in `models/protocols.toml`. Add
   `max-without-model = 0` under `[protocols]` in `baukit-check.toml`. If you have entries with a `tool`
   instead, set their number and the reason:

   ```toml
   [protocols]
   max-without-model = 1
   max-without-model-reason = "The draft lock guards one stored value. Its test runs random orders."
   ```

   Lower the number when an entry gets a model. A number higher than needed fails.
10. `baukit check` has a new check, `login-theme`. Products with a Keycloak login theme do this:
    - Copy `keycloak/themes/baukit-accessible/login/resources/js/theme-preferences.js`. When the application asked
      for light on a device set to dark, the old script left the title and the labels white on white. Also copy
      `keycloak/themes/baukit-accessible-test/login/theme.properties`, `scripts/keycloak-theme.browser.mjs` and
      `scripts/tests/keycloak_theme_preferences.test.mjs`. If another repository builds your Keycloak image from
      its own copy of the themes, update that copy too.
    - Run `baukit check login-theme --root .` and change each color that it names. It fails below a contrast of
      4.5:1. The red mark of a required field is the usual one, because Keycloak's `#c9190b` is too faint on a
      dark card. The [CLI guide](../guide/cli.md#login-theme) lists what it measures.
    - In your stylesheet, write the dark colors under `.pf-v5-theme-dark` and the light ones without a condition.
      `@media (prefers-color-scheme: ...)` ignores the mode that the application asked for.
    - Add `login-theme` after `overflow` to the `baukit check` lists in `.github/workflows/ci.yml` and `CLAUDE.md`.
      Strict products copy `scripts/quality-gate.sh` and `docs/quality-gate.md`.
11. `baukit check proofs` reads the header of every TLA+ model under `models/`. Each `<Name>/<Name>.tla`, and each
    other module there that declares variables, needs at least one `Guards:` and one `Mutant:` line. Trace specs
    and `models/lib` need none. Write each line in a `\*` comment, with paths from the repo root:

    ```tla
    \* Guards: backend/crates/app/src/payment.rs
    \* Mutant: models/Payment/Payment.tla: `/\ attempt = held[s]` -> `/\ TRUE`
    \* Omits: backend/crates/app/src/payment.rs::refund (a refund starts after the payment ended)
    ```

    The old text of a mutant occurs once in its file, `Mutant:` lines not counted. The check does not run the
    mutant, so make the change once and see that `baukit models check <Name>` fails.
    Add an `Omits:` line for each function that writes the same state and has no action in the model. It needs a
    reason and a function that exists. A `\*` comment that already starts with `Actor:`, `Store:`, `Ghost:`,
    `Hide:`, `States:`, `Scenario:` or `Omits:` must follow the [grammar](../verification.md#proof-headers), so
    reword a comment that only happens to start like that.
12. `baukit_sync::purge::guard_pull_cursor` is gone. Call `baukit_sync::pull::open_pull_window` instead, which was
    already in 0.51, so you can switch before the bump. [sync-pull-window.md](sync-pull-window.md) shows the old and
    the new call, what happens to the cursors that devices hold and how a full resync over several pages survives
    a purge. An adapter for `baukit_test::check_purge_horizon_conformance` also needs `pull_page`,
    `Position` and `push_deletion`.

    Two more helpers of `baukit-test` changed. Pass `|| generate` instead of `generate` to `assert_differential` and
    `check_differential`, which now build a fresh generator for each seed. `check_identity_erasure_conformance` now
    erases `foreign_subject` too, so do not use that subject after the check.
13. Products that purge tombstones: the `SELECT` of a `TombstoneTable` must go by a time the server set. If a push
    stores the client's time in `deleted_at`, follow
    [Purge by the time of the server](sync-pull-window.md#purge-by-the-time-of-the-server).
14. Every product: copy `scripts/process_runner.py` and `scripts/process_runner.test.py` from a fresh render. A program
    that runs out of time now ends with everything it started. Start a program that has to outlive its caller with
    `start_new_session=True`.
15. Web products: copy `web/e2e/tests/qa.ts`, so the axe specs check every page in dark and in light. Then give
    `ACCENT_SURFACES` in `web/src/settings/accent-presets.ts` the type from the template, and keep your page
    background as its first color per mode. Fix the dark colors that the specs now name. Text whose contrast axe
    cannot measure fails too. Put a plain background color behind text on an image or a gradient. A spec that calls
    `expectNoAxeViolations` leaves the page in light.
16. Mobile products: when the account changes, a late answer for the earlier one no longer changes the settings of
    the next. It could apply the default language and analytics choice, or store the default colors for the next
    start. The code that reads, saves and applies the preferences moved from `mobile/src/app-shell.tsx` to the new
    `mobile/src/app-preference-state.ts`. From a fresh render, copy both files, `mobile/src/app-preferences.ts` and
    `mobile/src/app-shell-late-answers.test.tsx`. If you changed one of these files, take over `applyAnswer` and
    `switchSubject`, and run every read, save and sync of the preferences through them. `AppPreferenceRuntime` has
    `identity` instead of `ready`.

    Products without sign-in, and apps that copied `usePreferenceActions` to store the analytics choice on the
    device: a refusal now stops analytics before the app saves it. It stays stopped for the session when the save
    fails, also after another setting changes or a sync writes the preferences. A sync no longer starts analytics for
    a grant that is still being saved. When that save fails, analytics follows the choice that the sync stored. The
    settings and the start screen say when the choice was not saved. Copy also
    `mobile/src/settings/analytics-choice.tsx`, `mobile/src/app-shell-refusal.test.tsx` and
    `mobile/src/unsaved-choice.test.tsx`. In `mobile/app/(tabs)/index.tsx` show `AnalyticsChoice` also while `notice`
    is `not_saved`. If you changed `app-shell.tsx`, take over `createDeviceConsent` with its calls in
    `app-preference-state.ts`, and the values that `AppShell` puts into its context without `accountConsent`. An own
    screen that shows the choice reads `consent` from `useAnalyticsConsent()`, not `preferences.analyticsConsent`.
    This part changes nothing for products that pass `accountConsent` to `AppShell`.
17. Products with a backend: copy `scripts/mutants.py` and `scripts/mutants.test.py`. Strict products: copy
    `scripts/gate.py`. Both need the `scripts/process_runner.py` of step 14, which has the new `running_process`.
    Mobile products: copy `mobile/scripts/qa/android-host-lock.py`. In own scripts whose handler of a stop signal
    raises, start programs with `running_process` and wait with `wait_for_end` instead of `Popen.wait` with a timeout.
18. Mobile apps with sign-in and a web build from Expo: a link that somebody opens signed out, and the page on which
    a session expired, now open after the sign-in. After a sign-out the next account starts on the start screen.
    - Every sign-in provider: copy the new `mobile/src/web-sign-in-return.ts` and
      `mobile/src/web-sign-in-link.test.tsx`, and `mobile/src/sign-in-return.ts` and
      `mobile/src/session-restore.test.tsx`. In `mobile/app/_layout.tsx` call
      `useWebSignInReturn(showsScreens, auth)` after `useLinkForOneAccount`. In
      `mobile/app/(auth)/sign-in.tsx` import `rememberSignInReturn` and `useReturnTo` from `web-sign-in-return` and
      read `returnTo` as the template does. Add `SIGN_IN_QUERY` and `parseSignInReturn` to `mobile/src/routes.ts`. Mock
      `./web-sign-in-return` in `mobile/src/account-erasure.test.tsx` and
      `mobile/src/authenticated-layout.test.tsx`, as the template does.
    - `useSignInReturn` now waits for the `state` event of the navigation container before it decides. Without this,
      the web build could open the start screen instead of the opened page when the session came back at once. Copy the
      new `mobile/src/session-before-router.test.tsx`. Do not add a `router.replace` to the page that is already open.
      It mounts the screen again, and typed text is lost. A test of yours that mocks `expo-router` and expects a
      `replace` has to call the listener that `addListener` of `useNavigationContainerRef` gets.
    - Without a web build too: `useLinkForOneAccount` takes the signed-in account instead of a boolean. In
      `mobile/app/_layout.tsx` call `useLinkForOneAccount(signedIn ? auth.subject : undefined)`, and copy
      `mobile/src/sign-in-return.ts` and the new `mobile/src/link-next-account.test.tsx`. The link of one account then
      stays closed for the next one, also when React changes the account in a transition.
    - Without a web build too: copy `mobile/src/opened-link.ts` and `opened-link.test.ts`. The app now remembers the
      link that started it apart from the last link it received while it ran, so neither opens again for the next
      account. A newer link that waits for the sign-in also stays when Android creates the activity anew. One limit
      stays without the change in `MainActivity`. If someone signs out and closes the app with Back, Android can keep
      its process. A tap on the link that was used last, or that started the app, then opens the start screen, for the
      same account and for the next one. A second tap in the running app opens it.
    - Name the query parameters that a page needs after the sign-in, or they are gone and nothing fails. Search your
      code for every query that you pass to `rememberSignInReturn` or as `returnTo`, and for every link to a route in
      `LINKABLE_ROUTES` that has one, for example in an email. Add each parameter to `SIGN_IN_QUERY`, such as
      `'/reports': ['reportId']`. This is about the web build only. The native app
      keeps the whole query while it runs. If Android ends it during the sign-in, the link opens without its query.
    - `sessionStorage` holds the path and the named parameters until the sign-in ends. Name none that is a secret.
      Mark a route whose path holds a secret as `'memory'` in `ROUTE_STORAGE`, see step 44.
    - The address no longer shows `?code=...&state=...` after the sign-in, and a reload no longer says
      that the sign-in did not finish. Copy the new `mobile/index.ts`, `mobile/src/sign-in/web-address.ts` and
      `mobile/src/sign-in/take-web-answer.ts`, and `mobile/src/web-sign-in-storage.test.ts`. Set
      `"main": "./index.ts"` in `mobile/package.json` and add `"index.ts"` to `include` in
      `mobile/tsconfig.json`. In `mobile/src/auth.ts` take `webRedirectUri()` as `redirectUri` and pass
      `webSessionEnvironment()` as the second argument of `BrowserSessionClient`. If you have an entry file of
      your own, import `./src/sign-in/take-web-answer` in it before `expo-router/entry`.
    - With Clerk or WorkOS, do the same in `browserClient` of `mobile/src/sign-in/local.ts` and `lab.ts` instead of
      `mobile/src/auth.ts`. Also copy `mobile/src/sign-in/take-web-answer.web.ts` and add
      `"src/sign-in/take-web-answer.web.ts!"` to `entry` in `mobile/knip.json`. With WorkOS, `browserClient` in
      `mobile/src/sign-in/production.ts` creates the `WorkOsWebClient` at once and calls its `takeCallback()`.
19. Web apps with sign-in: the page on which the user starts the sign-in opens again after it, also after an expired
    session. After a sign-out the next account starts on the start page.
    - Copy the new `web/src/sign-in-return.ts` and `web/src/sign-in-return.test.tsx`, and
      `web/src/account-deletion-link.ts`, `account-deletion-link.test.ts` and `routes.test.ts`. In `web/src/App.tsx`
      wrap `useAuthSession` in `useSignInReturn`, and pass its `signIn` to every sign-in button. Make `refreshSearch`
      in `web/src/app-hooks.ts` a `useCallback`, as the template does.
    - Add `SIGN_IN_QUERY` and `parseSignInReturn` to `web/src/routes.ts`. Name each query parameter that a page needs
      to open, or it is gone after the sign-in and nothing fails. Name none that is a secret, because
      `sessionStorage` holds it until the sign-in ends. Delete `parseAppRoute` if nothing else uses it.
    - If you stored pages of your own with `rememberSignInReturn(storage, route)`, call `signIn({ returnTo: route })`
      instead.
20. Products in a suite with a web build: a person who comes back to `/suite/linked` signed out has to connect the app
    again after the sign-in, because the one-time code no longer goes into `sessionStorage`. Check that your text for
    `suite_code_invalid` asks for that. Leave `/suite/linked` without an entry in `SIGN_IN_QUERY`. If you list
    `/suite/authorize`, name `client`, `state`, `code_challenge`, `hint` and `hint_domain`. Code that builds a
    `SuiteLinkedMachine` itself passes `platform`.
21. Mobile apps with `@baukit/data-contracts-expo-sqlite`: await every statement and every nested `transaction()` inside
    a transaction callback. This is what happens to work that the callback starts and does not await:
    - A statement that already runs when the callback ends is waited for and committed with the rest. If it fails, the
      transaction rolls back and rejects.
    - A nested `transaction()` that is still open when the callback ends makes the outer transaction roll back and
      reject.
    - A statement that starts after the callback has ended is refused with `storage_closed`, but everything before it is
      saved. Half of the work is then stored, and if nobody handles the rejected promise, nobody hears of it.

    A storage adapter of your own has to pass the new cases of the transaction contract suite in
    `@baukit/data-contracts/vitest`. A fake of `ExpoSqliteDatabase` that you wrote for tests needs
    `isInTransactionAsync()`.
22. Mobile apps with text fields: wrap the outermost `ScrollView` of each native page, modal and dialog that has one in
    `KeyboardAwareView`, and spread `keyboardAwareScrollProps` onto that `ScrollView`. Both come from
    `@baukit/a11y-core/native`. Remove your own `KeyboardAvoidingView` or keyboard padding there. Each `Modal` needs its
    own wrapper, and a dialog's backdrop has to be a `ScrollView`. Drop the bottom safe-area padding while
    `useKeyboardOpen()` is true.
23. Mobile apps with sign-in: a signed-in person who starts the app without network, or while the server fails, gets
    their local data.
    - In `mobile/` copy `src/server-profile.ts`, `src/api-session.ts`, `app/_layout.tsx` and `app/(tabs)/index.tsx`,
      and in `src/` the tests `server-profile.test.tsx`, `authenticated-layout.test.tsx` and the new
      `home-screen.test.tsx`. With Clerk or WorkOS also copy `sign-in/production.test.tsx`. If you built such a start
      yourself, delete your own entry in the secure store when you switch.
    - The server confirms the profile again after each token renewal. Code of yours that runs on a confirmation, such as
      a question for consent, must keep its own record that it ran for this account. Otherwise it runs at every renewal.
    - `useServerProfile` takes a third argument that says whether the sign-in was restored. It returns `profileId`
      without `profile` while only the device knows the profile. Search your code for every read of `profile`. A missing
      profile means unknown. Do not read it as "no", such as a feature that is off, and do not write it over cached
      data.
    - A screen that compares `apiSessionSubject()` after a load has to use `useApiSessionSubject()`, and load when the
      subject equals the one of the open partition. The local data can now be open before the server confirmed the
      profile.
    - Show local data first and the failure of a request beside it. Say "no items yet" only after the server answered.
    - Update the rows of your threat model from `docs/threat-model.md` of a fresh render, `M-04` and the data class of
      the saved account.
24. Mobile apps with Clerk through `createClerkExpoClient`: the app no longer renders below `ClerkProvider`. Search for
    imports from `@clerk/expo` and replace its hooks with the client or your `useAuth()`. Tests that mock `@clerk/expo`
    need `getClerkInstance`, and `status`, `on` and `off` on the value of `useClerk`.
25. Mobile apps with a `ClerkProvider` of their own that call `ClerkNativeClient.bind()`: `initialize()` returns after
    at most 5 seconds without a change on your side. For a start without network pass `{ storage, storageKey }` to the
    client, call `bind()` only once Clerk answered, call `loadFailed(cause)` when the SDK fails to load, and load it
    again. The section "Provider adapters" of the
    [auth-native README](../../typescript/packages/auth-native/README.md) has the details.
26. Mobile products that lease a phone from a device broker: copy `mobile/scripts/qa/android-env.sh`. It sends
    `10.0.2.2` on the leased phone to the machine that runs the tests. Delete a route of your own in
    `mobile/scripts/qa/local.sh` and list extra ports in `qa_reverse_ports`. The phone needs a `google_apis` system
    image. A `google_apis_playstore` image has no `su 0`, and the run fails with a message that says so, also when
    the app only uses `localhost`.
27. Mobile apps that set a font family for the native tabs: the open tab keeps the normal weight, because Android shows
    Roboto when a family without a bold file gets a bold weight. If your family has a real bold, set
    `activeFontWeight: '700'`. For a bold family with its own name, set `activeFontFamily`. Look in your own styles
    for a weight of 600 or more, or italic, next to a family with a single file.
    - All mobile apps: with an enlarged font size, Android draws the letters larger than a fixed line and can cut the
      lower part of g, j and p. Copy `mutedTextStyle` in `mobile/src/screen-styles.ts`, its use in
      `mobile/src/settings/analytics-choice.tsx` and the test `mobile/src/screen-styles.test.ts`. In your own styles
      replace a fixed `lineHeight` on text with `...lineHeightStyle(value)` from `@baukit/navigation/native`.
    - All mobile apps: native dialogs and the buttons of the Android navigation bar follow the look chosen in the app.
      Add `expo-navigation-bar` 57.0.3 and copy `mobile/src/theme.ts` with `mobile/src/theme-provider.test.tsx`. This
      needs a new native build.
    - All mobile apps: in a release build the app ends after a fatal error once the report was sent, or after two
      seconds. Nothing to change. A test that calls the global error handler with `isFatal` true outside `__DEV__`
      must wait for the previous handler.
28. Strict products: copy `scripts/gate.py`, `scripts/gate_compiler.py`, their tests and `docs/quality-gate.md`. The
    gate stops with exit code 2 when the temporary folder of the sccache server is gone. Run
    `sccache --stop-server` when no other build uses the server.
29. Web and mobile apps with sign-in, and every client that passes `onUnauthorized` to `createApiFetch`: when the token
    renewal fails, the call now rejects with a `NetworkError` whose `cause` is the error of the hook, or of
    `tokenProvider` when that rejects for the replay. Before, it rejected with the 401, as if the server had refused the
    session.
    - Delete code of your own that remembered such a failure to tell it from a refusal.
    - A `tokenProvider` that rejects before the first send now gives the message `API credentials could not be renewed`
      too, not `API network request failed`. Search your code and tests for the old text. With Clerk copy
      `mobile/src/sign-in/production.test.tsx`.
    - A hook of your own that throws to say that the session is over has to return `'handled'`. The caller then gets the
      401 as before.
    - Search for code that reads a 401 as a temporary failure because the renewal could have failed, and remove it. A
      401 now means a refusal wherever the hook rejects on a failed renewal, as `NativeOidcClient` does.
    - In `mobile/src/` copy `authenticated-api.test.ts` and `server-profile.test.tsx`, in `web/src/`
      `authenticated-api.test.ts`. They prove that a failed renewal keeps the session, and on mobile also the saved
      profile and the local data.
30. Web and mobile apps: declare the error reports that the app sends. `baukit check data-inventory` fails when an
    app creates the baukit telemetry client and `data-inventory.toml` has no `[reports.<name>]` entry.
    - Raise the CLI pin first. Older versions reject `[reports]` and the store purpose `diagnostics`.
    - Copy `[purposes.diagnostics]` and `[reports.client-errors]` from `data-inventory.toml` of a fresh render. Set
      `retention` to the retention of your log store.
    - Keep `linked = true` unless none of your logs and tables can lead from a report to a person.
      [Compliance](../guide/compliance.md#whether-a-report-is-linked-to-a-person) lists the facts for each answer.
    - Run `baukit compliance render` and commit `mobile/privacy-manifest.json`. Update the privacy answers in App
      Store Connect and the Data safety form in the Play Console, which now name crash logs and diagnostics.
31. Web apps: copy the template-owned `properties.ts`, `dialogs.ts`, `dialogs.test.ts`, `vite.config.ts` and
    `vite.config.test.ts` from `web/e2e/explore/`, also when you took some of them for 0.51.4. An app whose
    `web/vite.config.ts` exports a function no longer needs its own version of the explore config. In
    `web/e2e/qa.config.ts` add the type `QaDialogException` and the optional field `dialogsThatStayOpen` of `QaConfig`
    from a fresh render, or the type check of `web/e2e` fails. The file is yours, so no check compares it.
    - List each dialog that stays open on Escape on purpose, with its `data-testid` or accessible name and a reason.
      [Explore the UI at random](../guide/frontend.md#explore-the-ui-at-random) has the rules.
    - If your `spec.ts` exports the properties by name instead of `*`, add `listedDialogsHaveAButton`.
32. Backend products: run `baukit generate dockerfile`. A plain `docker build` of a second checkout could put the
    program of the first one into the image, because both share a Cargo target cache and Cargo compares only file
    times. Builds through `scripts/docker.sh` were safe. The cache has a new name, so the next image build compiles
    everything once. `docker buildx prune` removes the old cache.
33. If your product queued its recurring slots itself before it uses `WorkerRunner::with_recurring`, pass the
    text in front of the slot identifier in your old idempotency keys to `RecurringJob::with_key_prefix`.
    Otherwise each slot that is already queued runs a second time after the deploy.
34. Web and mobile apps with sign-in: the sign-in screen says why the provider refused, for example because a signed-in
    person opened the registration form, and offers to go on or to sign out first.
    - Web: copy `sign-in-refusal.ts`, `sign-in-choice.tsx` and `sign-in-refusal.test.tsx` into `web/src/`, and merge
      `App.tsx`, `auth-session.ts`, `sign-in-return.ts` and `identity-panel.tsx`. `signIn` takes
      `{ entry, returnTo }` now, so write `signIn({ returnTo: route })` for `signIn(route)`.
    - Mobile: copy `sign-in-refusal.ts`, `sign-in-choice.tsx` and `sign-in-refusal.test.tsx` into `mobile/src/`, and
      merge `auth.ts` and `app/(auth)/sign-in.tsx`. `signIn` takes the entry as its second argument.
    - With Clerk or WorkOS, or with an Expo web build, also merge the files in `src/sign-in/`.
    - Copy the texts `createAccount`, `openingRegistration` and `signInRefusal` from both languages of
      `src/settings/copy.ts`.
    - "Create account" on the web, also in an Expo web build, first asks Keycloak with `prompt=none` whether the browser
      is signed in there. If it is, the app shows the notice above and signs nobody in. If not, it shows "Opening
      registration…" and then the form. No other sign-in asks. Copy `App.test.tsx`, `sign-in-return.test.tsx`
      and `sign-in/entry.test.ts` into `web/src/`. A test of
      your own that expects `prompt=create` in the first request must answer it with `error=login_required` first. A
      mock of `./auth` whose `hasCallback` returns `true` needs `opensRegistration: () => false`. The native apps open
      the form at once.
    - A `BrowserFlowPort` of your own for `@baukit/auth-native` must pass on `prompt: 'create'`, which opens the
      registration form. Before, `prompt` was only ever `'login'`.
    - Add `SIGN_IN` to `src/product.ts` of each app. If your realm allows registration, set its `openRegistration` to
      `true`, and set `open_registration = true` under `[auth]` in `baukit.toml`. The screens then offer "Create
      account". Keep it `false` with Clerk or WorkOS.
    - If your realm asks people to confirm their e-mail address, the link in the mail may open a new tab. That tab
      now shows the sign-in screen when it has no session, and the first tab signs in on its own. Delete code of
      your own that waits for the other tab or that reads the text of `authorization_failed`.
35. Sign-in with Keycloak: copy `accessibility.js` in `keycloak/themes/baukit-accessible/login/resources/js/` and
    `theme.properties` in `keycloak/themes/baukit-accessible/login/`, also in every other place that holds a copy of
    the theme. From `scripts/`, copy `test-keycloak-theme-patches.sh`, `keycloak-theme.browser.mjs`, the new
    `keycloak-theme-realm.mjs` and `tests/keycloak_accessibility.test.mjs`. In `compose.yaml`, set both digests of
    Keycloak 26.8.4 to the one in that script. A theme that is a copy and not a child of `baukit-accessible` needs
    `keepRegistrationOpen` of `accessibility.js`. Without it, a registration form open in a second tab stops the
    first tab from signing in after the e-mail address is confirmed. If your own theme styles the message under an
    empty field through `[data-baukit-client-error]`, delete those rules: the message now has the classes of
    Keycloak's errors. In your stylesheet leave at least 7 px between a field and `.pf-v5-c-form__helper-text`, or a
    focus ring of 3 px with an offset of 3 px cuts through the text. If your theme draws such a ring outside the fields,
    also add `.pf-v5-c-form-control:focus-within { z-index: 1; }`, or the "Show" button covers its right edge. Delete a
    rule of your own that adds the gap above "Try another way", and your changed copy of
    `test-keycloak-theme-patches.sh` if a second service with a fixed host port was its reason.
36. Web apps with `@baukit/data-contracts-dexie`: search your code for `withTransaction`. Inside the callback use only
    the context, call it from the callback itself and await each call. A call on the store in there does not join the
    transaction. The browser then commits what the callback wrote so far, and `withTransaction` rejects. A context call
    from an event handler, a timer or after the callback ended rejects with `storage_closed`.
37. Platform operators on k3s: from now on 80 and 443 answer only on the addresses in
    `kubectl -n traefik get svc traefik -o jsonpath='{.status.loadBalancer.ingress}'`. A node without a Traefik pod
    refuses, and so does a node with one on any other address, such as a private or VPN address while the status
    lists the public one. Behind 1:1 NAT with the public address in `node-external-ip`, that is every request. Until now
    these answered, but Traefik saw a pod address instead of the client.
    1. Before the update, count the clients that use such an address with the access log commands in
       [Client IP](../../deploy/platform/traefik/README.md#client-ip). Then call every address from your DNS records,
       health checks and VPN with `curl --resolve <host>:443:<address> https://<host>/`, and compare the list with the
       status.
    2. Move clients to an address in the status, or change what is in it with `node-external-ip`. The same section says
       how, and which two patches keep the old behavior if you need the `node-ip` address and another one together.
    3. Update. The policy works at once.
    4. Remove the node ports that the Service still has. Without this, a restarted ServiceLB pod can pass requests
       with its own address for up to 2 seconds. A new cluster has no node ports, and you do not need this there:

       ```sh
       kubectl -n traefik patch svc traefik --type json \
         -p '[{"op":"remove","path":"/spec/ports/0/nodePort"},{"op":"remove","path":"/spec/ports/1/nodePort"}]'
       ```

    5. Call every address from the first step again.
38. Apps that link with other apps: roll the backend out before the web app and before the web build of the mobile app.
    Both send `automatic: true` with an approval the user did not click, and an older backend answers that with 422. The
    native app never sends it, because it shows no approval page. Then, in the app:
    - Where you call `new SuiteClient(transport)`, pass a second argument that says whether the account of this client
      is still signed in, such as `() => currentSubject() === subject`. `createSuiteRuntime` does it for you.
    - `suiteFetchTransport` takes only the `fetch` of an `@baukit/api-runtime` runtime with `sessionSubject`. With
      another `fetch`, a request can leave with the token of an account that signed in while the token was read. In
      `authenticated-api.ts` make `sessionSubject` required, pass it on without a condition and return
      `AccountBoundApiRuntime`. In `api.ts` keep the mark on the wrapper:
      `Object.assign(trackApiAvailability(api.fetch, apiAvailability), { accountBound: api.fetch.accountBound })`. The
      templates have both changes.
    - If you implement `SuiteTransport` yourself, add `accountBound: true`, and only when its requests really go
      through such a `fetch`.
    - Handle the new state `ended` of `SuiteAuthorizeMachine` and `useSuiteAuthorize`. Another account signed in. Show
      no error and nothing of the old account. Offer to load the page again.
    - If you use `SuiteAuthorizeMachine` without the React hook, build one per account and call `end()` when the page
      closes or the account changes. Keep the `key` or the check that starts your page over for another account. The
      machine notices the change only when it sends a request, so an open question would stay visible without it. An
      ended machine never starts again. An effect that runs twice, as in React's StrictMode, needs a new one.
    - Run the cases of `@baukit/suite-client/conformance` against your authorize and linked page. The package README
      describes the adapter.
    - In Rust, add `automatic: false` where you build an `AuthorizationRequest` yourself.
    - `cleanup` of the suite links now revokes an unused link and enqueues `suite.links.revoke`, so the other product
      ends its side too. Before, it deleted the link. A `SuiteLinkStore` of your own that deletes unused links must do
      the same.
    - Generate your OpenAPI document and its client again. `POST /suite/authorizations` has a new optional field and
      a 409 answer.
39. Web and mobile apps with sign-in: `@baukit/auth-web` and `@baukit/auth-native` export the same `OidcError`, so
    keep your imports and delete code that treated the two as different classes. If you wrapped `ClerkWebClient` to
    translate Clerk's own errors, delete that too: it rejects with an `OidcError`, and `retryable` says whether the
    account stays. `WorkOsWebClient.handleCallback()` now rejects the same way during an outage instead of resolving
    `false`. A test that mocks `Clerk` needs `loaded = true` in its fake. A `switch` or a `Record` over
    `OidcErrorCode` needs the codes of both packages. A test that compares the message of `invalid_token_response`
    needs `The sign-in service returned an invalid token response.` Web apps with Clerk or WorkOS also take
    `web/src/session-failure.ts` and `auth-session.ts` from a fresh render, so a page that opens during an outage
    shows the retry button and no error text.
40. Mobile apps with sign-in and an Expo web build: when the web build opens without a connection, it keeps the account
    and offers a retry. Copy `mobile/src/session-start.ts` and `session-unavailable.tsx`, and take `src/auth.ts`,
    `src/sign-in/port.ts`, `src/sign-in/browser-client.ts`, `app/(auth)/sign-in.tsx`, `app/_layout.tsx` and the text
    `sessionUnavailable` in `src/settings/copy.ts` from a fresh render.
    - `initialize()` rejects with `SessionUnconfirmedError` in this case. If your app publishes a session without a
      token instead, delete that. `useAuth()` then has `sessionUnavailable`, `ready` stays `false`, and no request
      can take it for a session.
    - If your app has a route gate of its own that waits for `ready`, show `SessionUnavailable` there too when
      `sessionUnavailable` is set. Otherwise the web build stays on its loading text while the sign-in service is down.
    - The phone still opens the saved profile. Nothing changes there.
41. Products with background loops of their own that query PostgreSQL: give each query a limit with
    `baukit_runtime::answer_limit` (feature `sqlx-postgres`). Without one, a loop whose connection the network
    dropped waits until the process restarts. The [baukit-runtime
    README](../../rust/crates/baukit-runtime/README.md#limits-for-database-waits) shows the calls. Handlers that run
    as jobs have the timeout of the job and need nothing. Neither do the loops of the baukit crates, and there is no
    setting. To find your loops:

    ```sh
    git grep -nE 'supervised_loop|tokio::spawn|tasks\.spawn' -- 'backend/*.rs' ':!*/tests/*'
    ```

    Platform backends without sign-in: copy the three methods `unreported`, `mark_reported` and
    `purge_reported_before` in `backend/crates/<app>-postgres/src/platform.rs` from a fresh render, and the
    `baukit-runtime` line in the `Cargo.toml` of that crate.
    `spawn_enqueue_listener` now opens its connection outside the pool you pass. Count one connection more for the
    process, and one place less for that pool.
    `PostgresJobStore` ends its own statements after 30 s, also in a worker whose pool has a longer `statement_timeout`.
    An enqueue outside a transaction of yours can return an error although the job is stored. If a caller repeats it,
    set `NewJob::idempotency_key`.
42. Products with an `EntitlementCache` of their own, which `git grep -nE 'EntitlementCache for' -- backend` finds. This
    step replaces step 21 of 0.51.4.
    - Rename `retained` to `stored` and return the row with a `RowVersion`. Every write gives the row a new version,
      also a write that repeats the content and an insert after a delete. On PostgreSQL select `xmin::text`.
    - Implement `require_revision` in one atomic step. When the row is missing or has a lower revision, write a free row
      at that revision with `valid_until` 0. Otherwise change nothing.
    - Implement `store_after` and `store_after_in_context` by the
      [rules in the receiver guide](../platform/platform-receiver.md#implement-store_after-in-your-own-cache). Compare
      the version, not the content. A cache that wraps another one passes `stored` and both calls on.
    - Enable the `platform-conformance` feature of `baukit-test` in your dev-dependencies and call
      `check_entitlement_cache_conformance` with your cache in a database test.

    An `AccountPlan` of your own takes the `revision` of the event as a new parameter of `evict_organization`. With the
    caches and plans of baukit there is nothing to do and no migration to run. If you grant the database login rights
    column by column, grant it `SELECT` on the whole table `platform_entitlement_cache`. While replicas of the older
    release still run, a held answer can bring an ended plan back until it expires.

    `Entitlements::current` now asks the hub up to three times when an event changes the row during a pull. A test
    that holds back a pull must answer each of them. One that answers only the first waits for good.
43. Platform operators with `components/tenant-database`: the processes of a product get database logins that cannot
    change tables, and the migrate Job gets one that can. An update of the component alone takes the tables away from
    the running product, so move each database first. The order is in
    [Move a database whose logins own the
    schema](../../deploy/platform/components/tenant-database/README.md#move-a-database-whose-logins-own-the-schema):
    1. As a superuser run `move-owner.sql` from the component. It gives the database and its tables to the new role
       `<database>_schema`. Right after it set `spec.owner: <database>_schema` on the `Database`, because CNPG puts
       the old owner back at the next change of that object.
    2. Release a migration that grants the tables to the group `<product>_app`, still with the owner login. It is
       `backend/migrations/0031_app_role_grants.sql` of the render, under the next free number of the product.
    3. Update `kyverno-policies`. Then add `appRole` to the ConfigMap, add `components/tenant-database-group`, update
       the component, and set `backing.postgres.passwordSecretRef.name: platform-db-<name>-app` and
       `backing.postgres.shared.migration.passwordSecretRef.name: platform-db-<name>-migrate` in one commit. With
       `components/tenant-database-certificate`, set
       `migration.clientCertificateSecretRef.name: platform-db-<name>-migrate-direct` instead of the second value.
    4. Run `finish-move.sql`. Only this takes the owner's rights from the logins of the processes. Then run the query
       from the README, which must return no row.

    To go back after the last step, run `GRANT <database>_schema TO <database>`. A dedicated cluster changes nothing
    until you set `backing.postgres.dedicated.urlSecretRef`.
44. Mobile apps with sign-in: a link that was opened signed out opens after the sign-in, also when Android ended the
    app in the meantime. A page with a code, such as an invitation, closes when its account ends or changes.
    - Copy `src/kept-route.ts`, `src/page-of-one-account.tsx` and the tests `link-after-restart.test.tsx`,
      `page-of-one-account.test.tsx` and `memory-route.test.tsx`. Take `src/opened-link.ts`, `src/sign-in-return.ts`,
      `src/web-sign-in-return.ts` and `src/link-next-account.test.tsx` from a fresh render. In `app/_layout.tsx`, import
      `pageOfOneAccount` and add `screenLayout={pageOfOneAccount}` to the `Stack`. Then remove your own file that stores
      a link for the sign-in, and your own code that closes an invitation when the account changes.
    - Add each page that a link opens to `LINKABLE_ROUTES`. Take `ROUTE_STORAGE` and `parseStoredRoute` in
      `src/routes.ts` from a fresh render. With a web build of the mobile app, also pass `storage: ROUTE_STORAGE` to
      `parseSignInReturn`.
    - Give each route with a placeholder an entry in `ROUTE_STORAGE`, or the typecheck fails: `'stored'` for an ordinary
      ID, `'memory'` when the path holds a secret, such as `/invite/[token]`. A `memory` route opens after the sign-in
      while the native app runs. After Android ended the process, and in the web build after the page load of the
      sign-in, the start screen opens and the person taps the link again.
    - The device keeps a `'stored'` route for 30 minutes and without its query, because a query can hold a one-time
      code.
    - If you call `createRouteGuard` with `keepQuery` yourself, in the web app too, pass `storage` as soon as the list
      has a route with a placeholder.
    - Every page at the root with parameters now closes when its account ends, except `delete-profile`. If a page offers
      another account, call `router.navigate` with the page and its parameters after `signOut` has resolved. If your API
      names the page that a person has to see after the sign-in, open it from the start screen as the
      [navigation guide](../guide/navigation.md) describes.
    - In tests that mock `./auth`, `useAuth` has to return the same session to every caller, because each root screen
      now calls it. Tests that mock `./routes` need `parseStoredRoute`.
45. Web apps with `createPostHogWebTransport`: events no longer carry `$current_url`, `$pathname`, `$referrer` or the
    first address of a session or person, because a path can hold a secret. Change insights that use them to an event
    property with the route pattern. `posthog-js` has to be 1.187.0 or newer. The SDK now keeps its state in memory,
    because it stored the first address of a session in `localStorage`. PostHog therefore counts one session and one
    device per page load. The ID of the person and a refusal of analytics stay, because Baukit stores them itself. To go
    back, pass `options: { persistence: 'localStorage+cookie' }`, but only if no path or query of your app holds a
    secret. If you wrap your own PostHog instance, set `persistence: 'memory'` and add a `before_send` that removes the
    addresses.
46. Web and mobile apps with sign-in: the record of a started suite connection is deleted with its account. Copy
    `src/suite-connection.ts` of each client from a fresh render, and call `eraseSuiteConnection(subject)` in the
    `erase` hook of `src/local-data.ts` as the fresh render does. Add `@baukit/suite-client`,
    `@baukit/integrations-client` and `@baukit/localization-core` to the client, and `src/suite-connection.ts!` to
    `entry` in its `knip.json`.

    Apps that connect to another app also check these points:
    - Pass `suiteConnectionStorage(profileId)` to `createSuiteRuntime` as `storage`, and delete a record that your app
      kept under a key of its own. A record older than ten minutes reads as none.
    - `useConnectedApps` drops a connect that is still being prepared when its screen unmounts. On Expo a screen stays
      mounted behind another one, so pass `focused: useIsFocused()`. If you call `connect` yourself, pass `{ signal }`
      and show nothing for the result `skipped` of the store, or `cancelled` with `dropped: true` of the session.
      Remove your own code for that.
    - Use `runtime.notices` instead of a notice store of your own. A transport that loads lazily has to ask
      `isCurrentIdentity` again after it has loaded.
47. Sign-in and announcements:
    - Expo web build with sign-in: when another tab signs in another account during an outage, the app closes the
      local data of the first one and offers a retry. Copy `src/session-start.ts`, `src/sign-in/browser-client.ts`,
      `src/sign-in/port.ts`, their tests and `src/other-tab-outage.test.tsx` from a fresh render, and take
      `onNextAccount` and `setHasCallback` in `src/auth.ts` from it. `useAuth().ready` can become `false` again while
      the account of another tab loads.
    - `WorkOsWebClient.handleCallback()` rejects with `token_exchange_failed` when WorkOS did not finish a sign-in. Code
      that calls it itself needs a `catch` that asks for a new sign-in.
    - It also rejects with `authorization_failed` and a `reason` when the person declined or WorkOS refused the sign-in.
      The template screens show it without a change. If you call `WorkOsWebClient` yourself, handle this error as you
      do for `BrowserSessionClient`. `logout({ thenLogin })` now opens the sign-in page of WorkOS after the sign-out.
    - `announce` keeps every message of the same moment. A test that mocks `AccessibilityInfo.announceForAccessibility`
      for a message without `assertive` has to mock `announceForAccessibilityWithOptions` and expect `{ queue: true }`.
      A test that reads the web live region finds each message in an element of its own, which goes away after
      7 seconds. The first message comes 0.4 seconds after `announce` created the region, because a screen reader can
      miss a text that arrives together with its region. To avoid the wait, render an empty, visually hidden
      `<div id="baukit-announcer" aria-live="polite"></div>` from the start of the page.
48. Web images, also with the web build of the mobile app: the logs no longer hold a code from a path.
    `web/nginx/default.conf` and `web/scripts/image-smoke.sh` are template-owned, so you get both when you copy the
    template-owned files. If your product keeps its own `default.conf`, copy the maps `$baukit_requested_part` and
    `$baukit_request_path`, the three CSP maps, `log_format baukit_access` and the `error_log` line by hand, and remove
    the `error_log` line in `/csp-reports`. The access log now has `GET /invite/*` for `/invite/CODE`, so change log
    queries that read a whole page path. The error log has only `emerg` lines, so look for a failed request by its
    status in the access log. A location in `product.d` can set its own `error_log`, but its lines hold whole
    addresses. Old log lines keep their codes until your log retention removes them.
    - The map `$baukit_request_path` expects the page at `/tmp/baukit-web/index.html`, as in the template. If your
      image serves the page from `/usr/share/nginx/html/index.html`, the log would show `/index.html` for every page.
      Put a line for the page before the line with `$sent_file`, because nginx takes the first expression that
      matches:

      ```nginx
      map "$upstream_status:$sent_http_etag:$request_filename" $baukit_request_path {
          default $baukit_requested_part;
          '~^:[^:]+:/usr/share/nginx/html/index\.html$' $baukit_requested_part;
          '~^:[^:]+:/usr/share/nginx/html(?<sent_file>/.+)$' $sent_file;
      }
      ```

      Then `/invite/CODE` is `/invite/*` in the log, `/settings` stays `/settings`, and a file keeps its full path.
49. Platform: Traefik's access log no longer has `RequestPath`. Change your own queries and dashboards that read it. The
    web image logs the first path segment, and the API logs the route pattern in `request completed`.
50. Strict products: the gate reruns fewer steps for a Maestro flow and for files that the backend image does not read,
    and it caps the cores of device and browser steps.
    - With mobile, add `affected_replaces = ["mobile/.maestro/**"]` under `[quality]`. Under `[quality.affected]` set
      `"mobile/.maestro/**" = ["android-build", "android-e2e", "maestro-lint"]`, and add
      `"mobile/.maestro/screens*" = ["mobile"]` and `"mobile/.maestro/navigation-back*" = ["mobile"]`. Name your own
      steps that read flows in the first entry. If your `mobile/**` entry has extra steps, copy them into the two
      others.
    - Run `python3 scripts/test-inventory.py`. For each finding, add the step to the entry, or put the file under
      `[[not_read]]` with a reason in `scripts/test-inventory.local.toml`.
    - If your scripts replace `step_images`, list what that step reads beyond the template's list in `image_inputs`
      under `[quality.cache]`. If the Dockerfile copies a folder that git does not track, or tracks only in part, list
      there what the folder is made from, with the script that writes it. For a wholly untracked folder every changed
      file reruns `images` until you do, and the gate names the path. For a partly tracked one the gate says nothing.
    - If your own `images` step scans for vulnerabilities, add the `day` probe or put `images` into `never`. Setting
      `probes` replaces the default ones, so repeat those you need.
    - If you keep a changed copy of `quality-gate.sh`, take over the new `after` values of `maestro-lint` and
      `android-build`, and add `gate_images.test.py` and `gate_readers.test.py` to `scripts-tests`.
    - `android-boot` gets at most 4 cores, and `android-e2e`, `playwright` and `webkit-repeats` at most 8.
      `sh scripts/quality-gate.sh --plan` shows the caps and marks each default. If one of these steps does heavy work
      of its own in your product, such as a large build inside `android-e2e`, set a higher value in
      `[quality.max_cores]`.
    - If you keep a changed copy of `scripts/gate.py`, take over `DEFAULT_MAX_CORES` and `core_caps` with their tests.
51. Products that sync data: check the statements that write `updated_at`, see the last point. With your own adapter
    for `createSyncConformanceTests` you also get six new cases, and a failing one is a bug in your sync client. The
    adapter interface is unchanged.
    - Cases that start with `a refused`: apply the server's row from the push answer in the transaction that settles
      the refused edit, unless a newer edit of the same row is pending. Do not require a newer revision or a newer
      time than the local row has. If the answer carries no row, let the server return it.
    - `an unresolved refused edit does not block a full resync`, only with `fullResync`: let `isResetSafe` ignore
      recorded refusals.
    - Rows that already differ from the server stay different after the fix. Set the pull cursor to zero once on
      each device. That helps only if a pull then replaces a row without a pending edit also at the same revision. If
      your client compares with `>`, change that to `>=` first. If it also skips a row because the local time is later,
      such as `updated_at` or a hybrid clock, run your full resync once instead.

      Don't tie this to a change of the local schema if that change drops tables. Unsent rows and the outbox must
      survive the reset, because the server does not have them. Store a marker next to the cursor instead, and write
      both in one transaction. This works with `ExpoSqliteStore` and `DexieStore`:

      ```ts
      import type { StoredRecord, TransactionalStorageStore } from '@baukit/data-contracts';
      import { FULL_RESYNC_CURSOR } from '@baukit/sync-client';

      const CURSOR_KEY = 'sync:cursor';
      const RESET_KEY = 'sync:cursor-reset:0.52.0';

      export function resetPullCursorOnce<T extends StoredRecord>(
        store: TransactionalStorageStore<T>,
      ): Promise<void> {
        return store.withTransaction(async ({ keyValues }) => {
          if ((await keyValues.get(RESET_KEY)) !== undefined) return;
          await keyValues.set(CURSOR_KEY, FULL_RESYNC_CURSOR);
          await keyValues.set(RESET_KEY, true);
        });
      }
      ```

      Use the key and the form of your own cursor. If you store `horizonRevision` with it, clear that in the same
      transaction. Call the function for each account after its store has opened, before the first pull and while none
      is under way. Otherwise the late answer of an interrupted pull writes the old cursor back. `SyncScheduler` must
      not have started yet.

      With tables of your own, do both writes in one `transaction` of `ExpoSqliteConnection`, or in one Dexie
      transaction. Put the marker where any key is allowed. A table that is read as the list of applied schema versions
      is the wrong place, and so is a record whose unknown fields are dropped when it is read. Test it with an unsent
      row in the store, and open the store a second time.
    - Mobile apps whose synced tables reference each other with foreign keys: open the database with
      `new ExpoSqliteConnection(database, { foreignKeys: false })`. A pull can bring a child before its parent. With
      foreign keys on, which stays the default, that page fails at each retry and the device stops syncing. `ON DELETE`
      then does nothing, so delete the children yourself. The [sync guide](../guide/data-and-sync.md#apply-a-pull-page)
      has the rules.
    - Servers whose clients compare `updated_at`: search for `updated_at = now()` in updates, upserts and tombstones
      of synced tables. Write `GREATEST(now(), <table>.updated_at + interval '1 millisecond')` instead.
      The generated `items` statements, the erasure statement in `data-inventory.toml` and the examples in the guide
      had `now()`, so check every table whose SQL started as a copy of them. This lists the places, also those that
      write a bound value:

      ```sh
      git grep -nE 'updated_at *= *(now\(\)|CURRENT_TIMESTAMP|EXCLUDED\.|\$[0-9])' -- '*.rs' '*.sql' '*.toml'
      ```

      Change an erasure statement in `data-inventory.toml` and in the source together, because `baukit check` compares
      them. Tables that no client pulls can keep `now()`. Leave migrations that already ran unchanged.
52. Backends: the API, the worker and the purges use a database login that cannot change tables. Only the migrate
    binary logs in as the owner. The login is `<product>_app`, with `_` for each `-` in the name. Create the role on a
    server before you release the migration of the first point, because the migration stops without it.
    - Copy `backend/migrations/0031_app_role_grants.sql` from the render under your next free number, and correct its
      name in the comment of `postgres/initdb/20-app-role.sql`. Add a `REVOKE` for each append-only table of your own.
    - If a migration of your own already grants rights to `<product>_app`, don't copy the file. Compare, and put what
      is missing into a new migration:
      - `CONNECT` on the database and `USAGE` on the schema `public`
      - `SELECT`, `INSERT`, `UPDATE` and `DELETE` on all tables, `USAGE` and `SELECT` on all sequences
      - the same rights as `ALTER DEFAULT PRIVILEGES`, for the tables of later migrations. They hold only for objects
        of the role that ran the statement, so that has to be the role that runs your migrations. `\ddp` in `psql`
        shows it.
      - no right on `_sqlx_migrations`
      - with sign-in: on `baukit_audit_entries` `UPDATE` only for the column `payload`, no `DELETE` on
        `baukit_audit_heads` and no `UPDATE` on `consent_records`

      If your role has another name, use it also in the files of the next point and in `managed.roles`.
    - Search your own scripts for `CREATE ROLE` and for reads of `_sqlx_migrations`. A script that builds a database,
      such as a restore drill, has to create `<product>_app` before it migrates, and only the owner can read
      `_sqlx_migrations` now. A seed that calls the migrator has to stop doing that, because it uses the login of the
      processes. The migrate Job runs before it.
    - Your tests that read every table need a pool of the owner. That is `baukit_test::assert_subject_erased`, and a
      conformance probe that looks for the rows of another tenant. With the login of the processes they fail with
      `42501` on `_sqlx_migrations`. Copy `owner_pool` from the template's `backend/tests/support/database.rs` and
      pass that pool only to the scan. The code under test keeps the restricted login.
    - `CREATE TEMP TABLE` still works for `<product>_app`. PostgreSQL gives `TEMPORARY` on a database to `PUBLIC`, and
      neither the migration nor compose, the test databases, a dedicated cluster or `components/tenant-database` take
      it away. If you revoked it yourself, grant it. This must return `t`:
      `SELECT has_database_privilege('<product>_app', current_database(), 'TEMPORARY')`. Behind the shared pooler,
      create and use the table in one transaction, with `ON COMMIT DROP`.
    - `SET ROLE` and `SET LOCAL ROLE` work only when the login is a member of the target role. The target role needs
      its own rights on the tables, because the grants of 0031 do not apply after the switch.
      - With `owner_create_role = true` a migration creates the role and runs `GRANT <role> TO <product>_app`. Add
        `WITH INHERIT FALSE` when the login must have these rights only after the switch. Don't list such a role in
        `inRoles`. CNPG grants without that option, so the login could then use the rights all the time. The setting
        works only when the cluster is created. On an existing cluster, a superuser runs `ALTER ROLE app CREATEROLE`.
      - CNPG keeps a membership that the owner granted, although `inRoles` does not list it. PostgreSQL 16 and newer
        store who granted a membership, and the operator's `REVOKE` covers only grants of a superuser. The log then
        repeats the warning `has not been granted membership`, and the `Cluster` status keeps the role under
        `pending-reconciliation`. Both are expected. So let the owner run these migrations, never a superuser.
      - On shared PostgreSQL the owner cannot create roles. Add the role as a `DatabaseRole` with `login: false` in the
        platform repository, and list it under `inRoles` of the group `<product>_app`. For `INHERIT FALSE` a superuser
        then runs `GRANT <role> TO <product>_app WITH INHERIT FALSE` once. CNPG leaves that option alone while the
        membership exists. Until that `GRANT`, the login has the rights of the role all the time, so run it before a
        migration gives the role any rights.
      - Check the result. One line with `inherit_option` true is enough to give the login the rights:

        ```sql
        SELECT roleid::regrole, grantor::regrole, inherit_option, set_option
        FROM pg_auth_members WHERE member = '<product>_app'::regrole;
        ```
    - Take over `postgres/initdb/10-owner.sql` and `20-app-role.sql`, the `db-up` and `migrate` targets of the
      `Makefile`, and the login `<product>_app` in `compose.yaml`, `.env.example` and, with a mobile app,
      `mobile/scripts/qa/services.sh`. Change your own `.env` too.
    - On every machine with an existing volume run `make db-up` before `make migrate`. Without it the migration stops
      with `role <product>_app is missing`.
    - In `migrate.rs` call `baukit_trace::database::create_events_table` behind the feature `trace-validation`. Add
      the optional dependency `baukit-trace` and the feature lines to the `Cargo.toml` of the bin crate.
    - Take over `backend/tests/support/database.rs`, `backend/tests/app_role.rs` and, with sign-in,
      `backend/tests/signed_in_processes.rs`. Start test databases through `support::database`. Use `owner_pool` only
      for setup that the product itself must not do. A test that then fails with `permission denied` shows a
      statement that would fail in production too.
    - Take over `scripts/backend-image-smoke.sh`, which uses both logins.
    - If you call `allow_outside_local` for `database.url`, `database.listen_url` or `rate_limit.redis_url`, set that
      URL outside local too. The call now allows only an address on this host. Before, it also allowed a missing one.
    - Dedicated PostgreSQL: create `app-login.enc.yaml` with the Secret `<app>-postgres-login` as
      `deploy/gitops/README.md` shows, and take over `managed.roles` and `backing.postgres.dedicated.urlSecretRef`. An
      existing cluster gets the role from `managed.roles`, because `postInitApplicationSQL` runs only on a new one.
      Let the Secret and `managed.roles` arrive before the release with the migration, but `urlSecretRef` only in the
      same push as the image tags. With it, a worker on the old image has no rights on its tables.
      [Release an image together with its settings](release-order.md#order) has the order.
      Give the new login a Secret with a new name. If only the URL inside `<app>-runtime` changes, Flagger rolls the
      API, but the worker keeps the owner's login until `kubectl rollout restart deployment/<app>-worker`. The old
      pods of the API use the owner's login until the canary has the status `Succeeded`. Lower the owner's connection
      limit only then, and only when `SELECT DISTINCT usename FROM pg_stat_activity` lists no owner. Before you go
      back to the old release, raise the limit again, or its pods get no connections.
    - Shared PostgreSQL: follow the order in step 43. The migrate Job gets its login from
      `backing.postgres.shared.migration`. Without it the Job uses the login of the processes, which then has to own
      the tables.
    - If `baukit check` reports a grant on a guarded table, revoke that right in a new migration, as 0031 does. The
      audit purge may keep `UPDATE (payload)` on `baukit_audit_entries`.
    - With TimescaleDB, check `timescaledb_information.job_stats` for failed jobs. Its policies run as the owner of the
      table, so a table that a migration gave to a `NOLOGIN` role keeps its old rows for ever.
      A new image does not update the extension in an existing database. `deploy/gitops/README.md` shows how to compare
      the versions and update it.
    - A `pg_dump` of one database holds no roles. Create the role before you restore one.
53. Mobile and web apps: a page that shows one record starts anew when the address names another one. Before, a link
    could swap the record under an open form, and the form saved the draft of A into B.
    - Mobile: list your pages with `git ls-files 'mobile/app/**' | grep '\['`. Each of them with a form, a selection
      or loaded data in its state has the fault in a section, in the tabs and in any nested navigator. On the root
      `Stack` only `dismissTo` and `useGoUp` cause it.
    - Set `screenLayout={pageOfOneRecord}` from `@baukit/navigation/expo-router` on `Tabs` and on the `Stack` of each
      section. Without sign-in also set it on the root `Stack`. With sign-in keep `pageOfOneAccount` there and copy
      `mobile/src/page-of-one-account.tsx` with its test, because it includes the new layout. In your own tests that
      mock `@baukit/navigation/expo-router`, spread `jest.requireActual` of the module, as `memory-route.test.tsx`
      does.
    - If you have such a layout of your own, replace it with the import and delete the file. Keep your tests of the
      pages. If you combined it with another layout, pass that one as `children`, as in the guide. A `key={id}` on a
      page can go once its navigator has the layout, but not where the id comes from the query.
    - A flow whose steps share their state, such as `setup/[step]`, and a page that waits for an outside service must
      keep their state. Leave them out by their route name, as the guide shows. In the root `Stack` of an app with
      sign-in they get `flowOfOneAccount`. Look for these pages before you set the layout.
    - The layout does not stop a request of the closed page. Check that each late write to a cache, a draft store or the
      database uses the id it started with.
    - Web: copy `web/src/route-state-view.tsx` and its test, and pass `record={id}` to each `DetailRouteStateView`. With
      a router of your own, follow [Screens that show one record](../guide/navigation.md#screens-that-show-one-record).
54. Mobile and web apps with the compact bar: the bar no longer scrolls sideways at a large text size. The labels shrink
    until all entries fit.
    - Remove a test or a Maestro step that scrolls the bar.
    - If your CSS sets the font size of `.bk-navigation-item` in the bar, multiply it by
      `var(--bk-navigation-label-scale, 1)`.
    - Look at the bar once at the largest text size of a phone. Shorten a label that ends in an ellipsis there.
55. Mobile apps: a Back button on a page that opens signed in and signed out needs a target for both states.
    `useGoBack('/')` and `useGoUp('/')` do nothing while `Stack.Protected` hides `/`.
    - Look at the page for an unknown address, legal pages, the page to which another service returns, and the page that
      stays open after an account was deleted. Pass `signedIn ? '/' : '/sign-in'` there, also to a `router.replace`.
    - A development build and tests now throw an error that names the hidden target. Jest counts as a development build,
      so a test that presses Back on such a page can fail after the bump with `a route guard hides`. The app has the
      same dead button. Pass the target for the state of the test, and expect that page. A test that renders the page
      in a route tree of its own needs the target there too.
    - The template has a page for an unknown address, `mobile/app/+not-found.tsx`. If you have one of your own, delete
      the new file and `mobile/src/not-found.test.tsx`, or merge them. Take over `mobile/scripts/screens-flow.mjs`,
      which leaves that page out of the Maestro flow.
56. Apps with an MCP server: tools can have names for people, which a client can show next to
    the tool name when it asks to approve a call.
    - To set them, call `with_tool_labels` in the function that builds your `McpServices`, as in
      [Name tools for people](../guide/mcp.md#name-tools-for-people). Labels are optional.
    - An app with labels must change `backend/tests/tool_drift.rs` to `service_schema`. `tool_schema` and
      `capability_schema` cannot see labels, so with them the test stays green when a label changes. Copy the test and
      `NoItems` from the fresh copy, and let `tools_schema` in the MCP crate return
      `service_schema(&exported_services())`. That function and `services`, which the router uses, must describe the same
      tools.
    - Export `backend/mcp-tools.json` again with the `mcp-tools` program and review it. It now also has resources,
      prompts and suite tools that this function adds.
    - A `match` on `McpConfigError` without a wildcard arm needs an arm for `ToolLabel`.
57. Web and mobile apps with `@baukit/api-runtime/idempotency`: search for `.settle(`. It takes the key of the send now,
    `settle(intent, key, outcome)`. Apps that only call `sendIdempotentMutation` change nothing there. If a
    `classifyError` of your own handles a code for a reused key other than `idempotency_key_reused`, return
    `'key-refused'` for it, and pass the code to `classifyMutationStatus(status, code)`. Without it the store keeps a
    key that the server never accepts. Tests that repeat a rejected write must expect the same key.
    - Before you take the new client, look at what your server stores for a rejected request. A receipt table of your
      own must hold nothing for a 4xx. The client keeps its key after a 4xx now, so a stored rejection would come back
      on every new try until `ttlMs` ends, for example "not enough credit" after the user topped up. The same goes for
      a row that you commit before the effect and mark as failed. Let the receipt roll back with the rejected write,
      and test that the same key succeeds once the reason is gone.
    - A key that is older than `ttlMs` while nobody knows whether its write happened: `keyFor` and
      `sendIdempotentMutation` now reject once with `idempotency_key_expired`. Before, the next send got a new key and
      could write twice. Show the user the state of the server and ask, or drop the write. Recognize it with
      `isIdempotencyKeyExpired(error)`.
    - The error comes also for a write that was only ever rejected, for example when a person sends the same form again
      the next day. Word the message so that it fits this case too.
    - An app that holds a claim on the server during a provider call answers "pending" for the same key until the claim
      ends, also after the provider answered with 429 or 400. The person now waits for that, because the key stays. Test
      the checkout once after the upgrade.
    - Search your outbox and queues for code that repeats a send after every error. It must not repeat this one.
    - Backends: a `match` on `IdempotencyError` of `baukit-http` without a wildcard arm needs an arm for `Expired`.
    - Optional, backends with a replay table of their own: `baukit-http` now has a receipt store. See
      [Keep receipts in PostgreSQL](../../rust/crates/baukit-http/README.md#keep-receipts-in-postgresql). Rows
      of the old table are not needed in the new one, but keep the old lookup until your retention is over, or
      switch while no client can have an open retry.
58. Web and mobile apps: pin Node and corepack in `mise.toml`, so the local gate uses the versions of the workflows.
    - Put these lines at the start of `[tools]`, in this order. If you pinned Node yourself, replace your line. When
      `node` comes first, mise uses an older corepack that somebody installed into the Node folder. A `postinstall`
      of `node` does not run again for a Node that is already installed.

      ```toml
      "npm:corepack" = "0.37.0"
      node = "26.15.1"
      ```

    - Set `node-version: 26.15.1` in every workflow. `baukit generate dockerfile` already writes this version.
    - Copy `scripts/rust-toolchain-pin.test.py` and run `python3 scripts/rust-toolchain-pin.test.py`. It names each
      workflow, Dockerfile, `.nvmrc` and `.node-version` with another Node version, and each `package.json` whose
      `engines` exclude it. Backends without an app copy only the script.
    - Run `mise install`, then `mise exec -- node --version` and `mise exec -- corepack --version`.
    - Strict: on each host in `gate-hosts.toml`, run `mise install` in a checkout and list the mise shims first in
      `path`. The gate leaves out a host with another Node or corepack than the pinned one.
    - Strict: copy `scripts/gate.py`, `scripts/gate.test.py` and `scripts/gate_remote.py`. On your machine the gate
      now stops with exit 2 before the first step when `node` or `corepack` is not the pinned version. Start it with
      `mise exec -- sh scripts/quality-gate.sh`, also in your own scripts.
59. An account must not learn which IDs and keys another account uses:
    - Backends with sign-in: copy `0028_identity_erasure_subject_key_index.sql` and
      `0029_identity_erasure_subject_keys.sql` from `backend/migrations/` under your next free numbers, in this order.
      Keep `-- no-transaction` in the first line of the first one. They can come before or after the grants of step 52.
      Apply both before the new binary starts. The old binary keeps working on the new schema.
    - If the second migration stops with "the unique index erasure_operations_subject_key_idx is missing or invalid",
      the index build was interrupted. Run `DROP INDEX CONCURRENTLY IF EXISTS erasure_operations_subject_key_idx;`,
      run the SQL of the first migration again, then the second one. It drops nothing before that.
    - Delete your code for `ErasureError::Conflict`, and the 409 `erasure_idempotency_conflict` from the erasure route.
      Generate your OpenAPI document and its client again. A client may keep its handling while an old server runs.
    - If you have an `ErasureStore` of your own: `lock_key` takes the subject before the key, and `KeyReceipt` has no
      `same_subject`. `receipt_for_key` and `peek_receipt_for_key` return only a receipt of the subject that asks.
    - Put the owner into the idempotency key of each job whose key holds an ID that a client can pick. The template's
      `created_job_key` hashes both. A job that is already queued keeps its old key, so a request that is retried
      across the upgrade can queue a second job.
    - Run `baukit check data-inventory`. It names each synced table with a unique key without its owner column, which is
      `owner_id` or `user_id`. Change the key to `(owner_id, id)` or `(user_id, id)`, together with the foreign keys and
      `ON CONFLICT` clauses that use it. If only the server picks the value, name the table with a reason under
      `[data-inventory.global-keys]` in `baukit-check.toml`.
    - Synced tables with `user_id`: run `baukit check maintenance` too. It skipped these tables before and now names
      each one that nothing purges. First make sure that every client rebuilds on a 409 `resync_required`. Then add a
      `TombstoneTable` whose selector returns `user_id AS owner_id`. `sync_revisions` and `sync_purge_horizons` must
      have the column `owner_id`. Without a table `sync_revisions`, `baukit-sync` cannot purge, so the finding asks
      for `Purges::with` and a delete of your own. To keep the rows, name the table with a reason under
      `[maintenance.unpurged-tables]` in `baukit-check.toml`.
60. Backends that renew the access tokens of connected providers themselves: replace that code with `TokenRenewals`
    from `baukit-integrations`. It renews a connection once at a time over all processes, keeps new tokens when the
    database is away for a moment, and does not bring back a connection that its owner removed.
    [Renew the access token](../guide/integrations.md#renew-the-access-token) has the calls. Keep this order:

    1. Enable the features `postgres` and `token-renewal` of `baukit-integrations`. Copy
       `TOKEN_RENEWALS_MIGRATION_SQL` into a migration under your next free number, after the one from step 52. It
       needs no `GRANT`, because the default privileges of that step cover new tables. Add the foreign key at the end
       of the file, with your owner table:

       ```sql
       ALTER TABLE baukit_token_renewals ADD CONSTRAINT baukit_token_renewals_owner
           FOREIGN KEY (owner_id) REFERENCES users (id) ON DELETE CASCADE;
       ```

    2. Call `erase_owner_renewals(connection, owner_id)` in your `ProductErasure`, after the statement that deletes the
       credentials and in the same transaction. Do it with the foreign key too. The key covers a renewal that starts
       after the call, and the call covers a product that keeps the owner row.
    3. Classify the table in `data-inventory.toml`, or `baukit check data-inventory` fails with one error per column.
       Use a purpose that your file defines:

       ```toml
       [tables.baukit_token_renewals]
       purpose = "operations"
       retention = "until the renewal ends or the owner connects again, disconnects or erases the account"
       legal_basis = "Art. 6(1)(b) GDPR"
       erasure = { delete = "erase_owner_renewals" }
       export = { exempt = "state of a running token renewal, not data the user gave" }

       [tables.baukit_token_renewals.columns]
       owner_id = { category = "user-id", personal = true }
       scope_id = { category = "identifier", personal = false }
       claim_id = { category = "identifier", personal = false }
       claimed_until = { category = "operational", personal = false }
       tokens_digest = { category = "credential", personal = true }
       attempts = { category = "operational", personal = false }
       retry_at = { category = "operational", personal = false }
       refused = { category = "operational", personal = false }
       ```

       The table needs no purge and no entry in your `models/protocols.toml`.
    4. With a vault table of your own, add a nullable `uuid` column for the version and implement
       `VersionedCredentialVault`. Run `check_versioned_vault_conformance` against it.
       `PostgresCredentialVault` implements the trait already.
    5. Compare the field names of your stored connections with the ones that a renewal reads. These are
       `access_token`, `refresh_token`, `access_expires_at` and `access_renew_at`. Both times are RFC 3339 text, and
       `access_renew_at` may be missing. Under other names a connection breaks. `current` returns it without an
       `access_token`, and `renew_refused` finds no `refresh_token` and answers `NeedsReconnect` without asking the
       provider. If only the expiry has another name or format, `current` never renews and each renewal waits for a 401.
       `access_renew_at` wins over `access_expires_at`, so a test that lets a token expire has to change both.

       SQL cannot rename a field, because its name is part of what the vault authenticates. Convert a connection
       before its first `current` or `renew_refused`, and only if it still has an old name. This function is for the
       old names `token`, `refresh` and `expires_at`, with the expiry in RFC 3339:

       ```rust
       const RENAMED: [(&str, &str); 3] = [
           ("token", ACCESS_TOKEN),
           ("refresh", REFRESH_TOKEN),
           ("expires_at", ACCESS_EXPIRES_AT),
       ];

       async fn rename_fields<V: VersionedCredentialVault>(
           vault: &V,
           owner_id: Uuid,
           scope_id: Uuid,
       ) -> Result<(), CredentialVaultError> {
           loop {
               let stored = vault.load_version(owner_id, scope_id).await?;
               if stored.secrets.get(ACCESS_TOKEN).is_some() {
                   return Ok(());
               }
               let mut secrets = CredentialSecrets::new();
               for name in stored.secrets.field_names() {
                   let renamed = RENAMED.iter().find(|(old, _)| *old == name);
                   if let Some(value) = stored.secrets.get(name) {
                       secrets.insert(renamed.map_or(name, |(_, new)| *new), value)?;
                   }
               }
               let replaced = vault
                   .replace_version(owner_id, scope_id, stored.version, &secrets)
                   .await?;
               if matches!(replaced, Replacement::Replaced(_)) {
                   return Ok(());
               }
           }
       }
       ```

       Adapt the first check when your access token already has the right name and another field does not.
    6. Implement `TokenProvider` with one request and no retry. Replace your refresh code with `current` and
       `renew_refused`, store new connections with `ProviderTokens::into_secrets`, and remove a connection with
       `disconnect`. At shutdown run `shutdown.run_during_drain(renewals.pending().stored())` before the pool closes.
    7. For this release stop every process with the old refresh code before the first new one starts. The old code knows
       neither the claim nor the new names, so in a rolling deploy both could send the same refresh token. A Flagger
       canary is such a deploy, for the API and for the worker.
       [Stop the old release before the new one starts](release-order.md#stop-the-old-release-before-the-new-one-starts)
       has the commands. The API is down for several minutes. If only the worker reads, stores and renews these tokens,
       stop only the worker. The API then stays up, and its canary may run as usual.

       An old process that gets a new token and is killed before it stores it loses that token, as in each deploy
       before. Release when no renewal is due, and check that your old code ends a running one
       within `terminationGracePeriodSeconds`. If it does not, raise that value in a release before this one.

       Don't go back to the old release once `rename_fields` has converted a connection. The old code does not find its
       fields. Fix the new release instead.
    8. Remove `rename_fields` once every connection is converted. The names are not encrypted. With
       `PostgresCredentialVault` this lists what is stored:
       `SELECT field_names, count(*) FROM baukit_credentials GROUP BY field_names`.
    9. Alert on `integration_token_renewals_total` with the outcomes `unreadable`, `misconfigured` and `not_stored`.
       The owner of the connection does not see these.
61. Apps with a browser session (`BrowserSessionClient` and the `/auth/session` routes): a refused refresh keeps the
    cookie, and the client has the cookie deleted after an account deletion.
    - `POST /auth/session/refresh` answers `401` without a `Set-Cookie`. Remove the assertion from a test that expects
      `Max-Age=0` there. `POST /auth/session/logout` still deletes the cookie.
    - `clearSession({ reason: 'profile_erased', erased })` sends one more `POST /auth/session/logout` in the
      background. Let a fetch double that fails on an unknown request answer it with `204`.
    - The template calls only `clearSession` after a deletion, so there is nothing to copy. If your app also calls the
      logout route itself to remove the cookie, drop that call. Keep a `logout()` that opens the sign-out page of the
      provider, because `clearSession` does not open it.
62. Strict, with `slots` in `gate-hosts.toml`: copy `scripts/gate.py`, `scripts/gate_remote.py`,
    `scripts/gate_remote.test.py` and `docs/gate-remote-hosts.md`. The gate frees a host's slot once no step needs it.
63. Products with MCP: `mcp.oauth_client_ids`, a list, replaces `mcp.oauth_client_id`. Find the old key with
    `git grep -niE 'oauth_client_id\b'`. It stops the start, in a file and as an environment variable. Only products
    with Clerk set it. The code below changes in every product with MCP.

    ```toml
    # before
    [mcp]
    oauth_client_id = "client_a"
    # after
    [mcp]
    oauth_client_ids = ["client_a"]
    ```

    - In the environment, `<PREFIX>__MCP__OAUTH_CLIENT_ID: client_a` becomes
      `<PREFIX>__MCP__OAUTH_CLIENT_IDS: '["client_a"]'`. The chart's `config.overrides` leaves the prefix out.
    - The new image refuses the old name, and the old image refuses the new one, in the API, the worker, the purges and
      the migrate Job. Put the variable into `environment.yaml` of each environment, not into `base/`, and let it reach
      Flux in the same push as the image tags of that environment. During the canary, `<app>-api-primary` keeps the old
      image and the old name. To go back, revert both in one push.
      [Release an image together with its settings](release-order.md) has the commands, what happens when only one half
      arrives, and the case that the variable is in a Secret.
    - Don't remove the old name first to get around this. Without a client list, a Clerk API either stops or, with
      `mcp.required_scopes`, accepts every client that carries these scopes.
    - In `backend/crates/<app>-bin/src/config.rs` add `.environment_collection("mcp.oauth_client_ids")` next to
      `mcp.allowed_origins`. Without it the variable fails the load.
    - In `lib.rs` of that crate the check for Clerk reads `self.mcp.oauth_client_ids.is_empty()`. In `identity.rs` copy
      the Clerk branch of `mcp_verifier`. Choose `ClerkMcpVerifier` only when the list is empty, and don't filter blank
      entries out first. Otherwise a blank entry opens the endpoint to every client that carries the required scopes.
    - Copy the changes of `backend/tests/config_loader.rs` and `backend/tests/provider_config.rs`, and accept the
      renamed key in the snapshot of the effective settings.
    - Own code that calls `ClerkOAuthVerifier::new` or `from_jwks_uri` passes a list: `["client_a"]` instead of
      `"client_a"`.
    - Before you list a second client, check that it is dedicated to this MCP resource. Clerk's OAuth tokens are not
      checked against an audience, so a client that serves several products must not be listed. Grant each client only
      the scopes it needs. See [Clerk](../guide/mcp.md#clerk).
64. Mobile apps with sign-in: a new session no longer keeps the reason why the last one ended. Before, an app that
    showed "Your session expired" could get a session without its own sign-in button, for example from the QA link. It
    then waited on an empty page until a restart.
    - `mobile/src/auth.ts`: keep the `AccountState` of `@baukit/auth-native` in one `useState`, and set it in the
      listener of `subscribeAccountState(authClient, listener)`. That one call replaces `authClient.subscribe` and
      `authClient.subscribeSessionExpired`.
    - Remove your state for the session, `sessionExpiredReason` and `erased`, also where they are part of a `Notice`,
      and the text "Your session expired" that you kept beside them. Read them from `session` and `ended`.
    - Remove an effect or a listener that clears the reason when a session arrives. The page rendered once with both.
    - When `initialize()` returns no session, leave the state as it is. The end can come during the start.
    - When a sign-in starts, set the state to `{ session }` or `{}`. A `subscribeNextAccount` listener sets `{}`.
    - A handler of your own for `profile_erased` erases the profile that `erased` names, by `profileId` or by `account`.
      It never takes the open partition or the last account seen, because that can already be the next person.
      `useSessionPersistence` does this when it gets `erased`. Without it, it erases the last confirmed profile.
    - `mobile/app/_layout.tsx`: pass `client: authClient` to `useSessionPersistence`, as the fresh render does through
      `persistence`. The hook then erases at the event. Without it, a next session that arrives before React renders
      the end hides the event, and the erased data stays on the device.
    - An app that ends the session itself after an erasure calls `clearSession({ reason: 'profile_erased', erased })`
      through `createAccountSession(authClient, subject)`, so a late answer cannot end the session of the next account.
      Erase the local data before that call, because it does nothing once another account is signed in.
    - Copy `mobile/src/account-erasure.test.tsx`. Its last four tests fail while an app keeps both,
      and the one before them fails without `client`.
    - With an Expo web build, copy `mobile/src/web-sign-in-return.ts` and `web-sign-in-link.test.tsx`, after `auth.ts`.
    - `subscribeSessionExpired()` of the OIDC, WorkOS and Clerk clients in `@baukit/auth-native` now calls the listener
      before the device has deleted the saved session. A listener that needs the deletion to be over must wait for
      the call that ended the session.
    - Web apps with sign-in: pass `client: authClient` in `web/src/auth-session.ts` too, and copy
      `web/src/account-erasure.test.tsx`.
65. Web and mobile apps that pass `onProfileErased` or `onUnauthorizedExhausted` to `createApiRuntime`, `createApiFetch`
    or `createApiClient`: both need `sessionSubject` now. Without it the code does not compile, and JavaScript gets an
    error when it creates the runtime. Before, a late 401 of one account could end the session of the account that
    signed in meanwhile. The generated `authenticated-api.ts` passes it already.
    - Pass `sessionSubject` with the subject or the confirmed profile of the session that `tokenProvider` answers for,
      or `undefined` while you don't know it. Read it from the session client, not from React state, so that it changes
      in the same tick as the token.
    - An account check of your own in these hooks can go then. The runtime compares before it calls them.
    - End the session first and do everything else afterwards. The runtime does not compare again while the hook runs. A
      hook that first waits for storage can end the session of an account that signed in during that wait. Work after
      `clearSession` uses `context.subject` and `context.refusedAccount`, the `erased` of step 24 under 0.51.4, not the
      account that is signed in by then.
    - An app without accounts leaves all three options out.
    - `ApiRuntimeOptions` is a union now. Replace `interface X extends ApiRuntimeOptions` with
      `type X = ApiRuntimeOptions & { ... }`.
66. Web and mobile apps with sign-in: when the server says that a profile is erased after its account signed out or the
    next one signed in, the app now deletes the local data of that profile. Before, nothing told the app, and the data
    stayed on the device. Do steps 64 and 65 first.
    - Copy `src/erased-profiles.ts`. It holds one `ErasedProfileReports` of `@baukit/data-contracts`.
    - `src/authenticated-api.ts`: take the option `onOtherProfileErased`. `src/api.ts`: pass `otherErasures.report`.
    - `src/local-data.ts`: pass `otherErasures` to `useSessionPersistence`. An app that calls the lifecycle itself calls
      `handleAccountErased({ profileId: subject, account: refusedAccount })`.
    - `profileId` must be the ID that your app passes to `selectSubject` or, with the hook, as `profileId` to
      `useSessionPersistence`. `subject` is what `sessionSubject` returned for the refused request. The confirmed
      profile ID is right. A counter of sessions or the `sub` of the token also binds a request to its session, but
      names no local data. Return the confirmed profile ID instead, or keep the profile ID of each request yourself
      and report that. With another value nothing is deleted, and nothing fails. Without `profileId`, a report about
      the partition that is still selected is lost.
    - Test it once in your app: confirm a profile, read what your `sessionSubject` returns, sign out, and call
      `handleAccountErased({ profileId: thatValue, account })` on the lifecycle with the account of the token. It
      resolves `erased`, or `waits-for-close` when the partition is still open. A wrong ID gives `not-found`.
      `kept` means that a partition of that profile exists, but the report does not prove that it is the erased one.
    - `handleAccountErased` returns that result now instead of nothing. TypeScript refuses a hook that returns the call
      directly, so write `async ({ ... }) => { await lifecycle.handleAccountErased({ ... }); }`.
    - A handler of your own for `onOtherProfileErased` never ends the session and never touches the open partition. It
      can run more than once for one profile.
    - Delete what your app keeps for a profile outside the local store in the `erase` hook of the lifecycle. It
      runs for these profiles too, with their `subject`, not the one that is signed in.
    - With opaque access tokens nothing is deleted this way. Keep `purgeSignedOutPartitions` for them.
    - Copy `src/account-erasure.test.tsx`. Its tests for a late refusal fail without these changes.
67. Apps with sign-in: `clearSession({ reason: 'profile_erased', erased })` requires `erased`. Before, a call without it
    could end the session and leave the data of the deleted profile on the device.
    - In `onProfileErased`, pass `erased: { profileId: context.subject, account: context.refusedAccount }`.
    - Do not read the account from the client in the event. The client has no session by then, and after a late call it
      already has the next person.
    - `deleteProfile` in `mobile/src/delete-profile.ts` and `web/src/delete-profile.ts` requires `profileId`. Copy both
      with their tests and `web/src/delete-profile-route.tsx`. Pass the profile whose local data is open.
    - In `authenticated-api.ts`, type `clearSession` of `AuthTokenClient` with `ClearSessionOptions` from
      `@baukit/api-runtime`, and remove your own `ErasedProfile`.
68. Apps with a service worker that uses `@baukit/pwa-web`: earlier workers stored every page, and every API answer
    to a request without `Authorization`, under its full address. So sign-in codes, invitation codes and private
    answers may lie in the browsers of your users now. The new worker stores none of them, but it does not delete the
    old entries.
    - Change every cache name that your `putCache` writes to, and delete the old names in the `activate` handler with
      `cleanupCaches`. It deletes whole caches by name, so a cache that keeps its name keeps its entries. Install the
      app shell into the new cache.
    - Build the worker copy again with `build:sw`.
    - Name the runtime configuration that the app needs to start offline: `storedPaths: ['/runtime-config.json']`, or
      `/runtime-config.js` if you serve that. The web image sends it with `no-store`, so without this line the app no
      longer starts offline. Remove the same path from `neverCachedPathPrefixes`, which comes first.
    - Remove checks of `Cache-Control` from your own `putCache` and `isCacheable`. The listener makes them before it
      calls either, and a check of your own would refuse the paths in `storedPaths`.
    - Set `navigationFallback` if the app opens offline, and store that page in the `install` handler. A visit no
      longer refreshes it. A new version of `sw.js` does, or `'/'` in both fallbacks and in `storedPaths`.
    - A single-page app sets both `navigationFallback` and `navigationTimeoutFallback` to its start page. The first
      one is for a failed network, the second for a network that has not answered after `networkTimeoutMs`. Without the
      second, every page waits without a limit on a slow network, because its address is no longer stored. If your
      fallback is an offline notice, leave the second out, so that nobody who is online sees the notice.
    - Put pages that a server answers with its own content under `neverCachedPathPrefixes`. They get no fallback.
    - Requests to other origins, API reads and other reads go to the browser. To store them, name the origin in
      `cachedOrigins`, or set `apiStrategy` or `defaultStrategy`. `defaultStrategy` no longer applies to pages.
      An answer with `no-store` or `private` is not stored then either, and `baukit-http` sends both by default.
    - The listener reads `response.headers`. Add `headers: new Headers()` to the answers in your worker tests.
      `decideCacheStrategy` returns `browser` for a method other than GET and for an origin that is not named.

    To check it, open an address with `?code=test` in a build with the worker, and look at Cache Storage in the
    developer tools. No entry may have that address.

69. Mobile and web apps: search for `AbortError` near `poll`, `erase` and `recheckServerSubjectBeforeSyncAdoption`.
    An abort of these calls is now a `NetworkError` with `aborted: true`, so check `error.aborted`. On a phone the
    page after an account deletion can now read the status, before that every read with a `signal` failed there.
    - Your own mobile code: React Native has no `signal.throwIfAborted()` and no `signal.reason`, and
      `controller.abort(error)` drops `error`. Use `throwIfAborted(signal)` from `@baukit/api-runtime`, and keep a
      reason that someone reads in a variable of your own.
    - A repository with packages that its mobile app loads: name them in `deviceFiles` of the factory `library`, and
      fix what the lint rules then report.
70. Mobile apps: fix the findings of `baukit/no-missing-device-crypto`. React Native has no global `crypto`, so
    `crypto.randomUUID()` and `v4()` or `v7()` of `uuid` throw on a device. Use `randomUUID` from `expo-crypto`.
    - Pass `keyFactory: randomUUID` from `expo-crypto` to every `createIdempotencyKeyStore` and
      `createProfileErasureClient`. Without it the first send throws on a device. Pass `uuidFactory: randomUUID` to
      `new AnalyticsClient`. Without it the client throws when it is created and no anonymous id is stored yet,
      and on every `reset()`.
    - Copy `mobile/src/test/native-runtime.ts`. It removes the global `crypto` in Jest, so a test fails where the
      device would. A test that needs hashes gets them from its mock of `expo-crypto`. A Jest test that simulates a
      browser defines `crypto` itself, with `webcrypto` from `node:crypto`, and restores it afterwards, as
      `mobile/src/web-sign-in-storage.test.ts` in the render of an app with sign-in shows.
71. Workers: a failed job writes a log line with `job_kind`, `job_id`, `job_attempt`, `job_max_attempts` and
    `error_code`. It is a WARN `job failed` when the job fails for good and an INFO `job attempt failed, the job runs
    again` for a retry. Before, the error was only in `last_error`.
    - `error_code` is the message of the `JobError` only when it is lower-case snake case of at most 48 characters.
      Otherwise the line says `unclassified`. Search your handlers for `JobError::` and give each error a code such
      as `provider_unavailable`. Replace `error.to_string()` too, because it can hold personal data.
    - Remove log lines of your own that repeat the failure of an attempt.
    - `last_error` of the jobs in baukit is a code now, for example `job_timed_out` in place of `job timed out` and
      `lease_expired` in place of `worker lease expired after final attempt`. `egress_job_error` writes `circuit_open`
      without `outbound call failed: ` in front. Change the queries, alerts and tests that compare these texts. The
      changelogs of `baukit-jobs`, `-audit`, `-ops`, `-erasure` and `-data-subject` name the changes. Rows from before
      the upgrade keep their text.
    - An alert or a saved search on `Suite job failed` finds nothing any more. Search for `job failed` with the
      `job_kind` of the suite jobs.
72. Backends with the strict gate: the `mutants` step shares one build between all checkouts of the product on a
    host. Copy `scripts/mutants.py`, `scripts/mutants_build.py`, `scripts/mutants_progress.py`,
    `scripts/caught_mutants.py`, `scripts/gate.py`, `scripts/gate_counts.py`, the tests beside them and
    `docs/quality-gate.md`.
    - Run `python3 scripts/mutants.py build` once on each host that runs the gate. It builds the unmutated tests
      without a time limit into `~/.cache/baukit/mutants/<app>`. Without it the first gates build for up to `build`
      seconds of `[quality.mutants_budget_seconds]` each, until the build is done. If your gate runs with
      `RUSTC_WRAPPER` set, set the same value here, because another wrapper empties the build.
    - A step that tests no mutant now shows as `not tested`, with the reason in the last lines of the gate. A script
      of your own that reads step statuses from `timings.json` must not count it as a pass. `deferred to nightly` is
      such a step too.
    - When the step says that the limit of the build is too short for this computer, run the same command there, or
      raise `build`.
    - If you set `first_run` high because the build was part of it, set it back to the time your slowest crate needs
      for one mutant.
    - The folders of all products on a host together take at most 20 GB. One build takes 8 to 13 GB, and about 4 to
      7 GB with sccache or kache. A host that runs the gates of many products builds less often with a higher
      `BAUKIT_MUTANTS_CACHE_GB`.
    - Delete `.mutants/target` and `.mutants/tree` in your checkouts. Only `make mutants` still uses them.
73. Apps whose mobile app serves the PWA, so without a web app: copy `mobile/scripts/build-tracked-worker.sh` and
    `scripts/quality-gate.sh`, and in `.github/workflows/ci.yml` the step "Export and verify the mobile PWA". Before,
    the gate built the worker and then compared it with itself, so a stale worker in git never failed. Now
    `mobile-service-worker` fails when `build:sw` changes a file that git tracks. If you commit the worker, for
    example in `mobile/public/`, run `corepack pnpm --dir mobile run build:sw` and commit the file. A worker that is
    only in `mobile/dist/` needs nothing else.
74. Products that mount the data subject server: add `0004_data_subject_expired_attempt.sql` of `baukit-data-subject`
    (`POSTGRES_EXPIRED_ATTEMPT_MIGRATION_SQL`) to your migrations as the next file. It replaces one trigger function
    and locks no table. Until it has run, a claim that ends an expired job waits for the attempt that still works on
    the operation, and jobs of other types wait with it.
75. Web apps with the strict gate: an empty `quality.critical_paths` no longer passes unseen. The gate shows
    `webkit-repeats` as `not tested` and repeats that in its last lines. Copy `scripts/quality-gate.sh`, and list the
    specs of the paths your users need most, such as `critical_paths = ["e2e/tests/checkout.spec.ts"]`.
76. Backends whose `PlatformEventHandler` stores rows about people, such as seat holders: write those rows through
    `EventWriteGuard` of `baukit-suite`, as
    [the receiver guide](../platform/platform-receiver.md#rows-about-people-in-your-own-handler) shows. Before, a late
    event could store a row of a person who had erased the account. Check your tables for rows that such events left.
    `EntitlementEventHandler` now rejects `seat.changed` for another product, so you can delete your own comparison of
    the product.
77. Mobile apps: copy `mobile/scripts/check-js-bundle.mjs`, its test and `mobile/scripts/qa/build-android.sh`, and add
    `scripts/check-js-bundle.test.mjs` to `test:scripts` in `mobile/package.json`. A debug build for the Android tests
    now stops when Hermes would run a function of the bundle wrongly. If it does, look for a tool of your own that
    minifies the bundle or for a dependency that ships such a function already.
78. Web apps: copy `web/scripts/ui-explore.mjs` and `web/scripts/ui-explore.test.mjs`. `web-unit` now fails when
    Bombadil cannot load `web/e2e/explore/spec.ts`. Move imports to the top of each file the spec reaches, and use no
    `URL`, `URLSearchParams` or `btoa` outside `extract` and custom actions. Then run `make ui-explore` once. It fails
    with fewer than 2.5 steps per second that are not `Waiting`.
    [Explore the UI at random](../guide/frontend.md#explore-the-ui-at-random) says how to find the cause.
79. Products with the platform receiver and without auth: a hub erasure and an `entitlements.changed` event that ran at
    once could leave an entitlement row of the erased person.
    - Copy `backend/crates/<app>-postgres/src/platform.rs` and the new tests in `backend/tests/platform_integration.rs`.
      Keep your own deletes in `erase_subject`.
    - Call `forget_if_erased(subject)` after each `entitlements.current(subject, now)`, and drop the answer when it
      returns `true`.
    - If your `PlatformEvents` stores rows about people, call `lock_and_find_erased` before it writes and skip the people
      that it returns.
    - When every replica runs the new version, delete the rows that are left:
      `DELETE FROM platform_entitlement_cache WHERE sha256(convert_to(subject, 'UTF8')) IN (SELECT subject_digest FROM platform_erasures);`
80. Backends and web apps: run `baukit generate dockerfile`. The Dockerfiles now pin the `docker/dockerfile` frontend by
    digest. Once BuildKit has it, a build goes on when the registry doesn't answer. Copy the new
    `scripts/docker-retry.sh` together with
    `scripts/backend-image-smoke.sh`, `scripts/backend-image-smoke.test.py` and `web/scripts/image-smoke.sh`, which
    need it. They ask the registry for the images before each build and try again after a network error.
    - A Dockerfile of your own: add the digest to its `# syntax=` line and to its base images. With a tag alone,
      a build needs an answer from the registry every time.
81. Products that mount the data subject server: add `0005_data_subject_cancelled_job.sql` of `baukit-data-subject`
    (`POSTGRES_CANCELLED_JOB_MIGRATION_SQL`) to your migrations, after the file of step 74. Until it has run, an export
    or erasure whose job was cancelled stays `pending` for ever. The migration also fails the operations that are stuck
    like that already.
82. Web apps with sign-in that have `web/e2e/stack`: copy `session.ts`, `session.spec.ts`, `stored-tokens.ts` and
    `stored-tokens.test.ts` from there. When the check for sign-in tokens in browser storage failed, it printed the
    whole storage, tokens included, into the log. It now names only the places. It also reads IndexedDB keys, maps, sets
    and binary values, so it can find a token that it missed before.
    - `persistedBrowserState` returns a list of entries instead of a string. Pass it to `expectNoToken`. In a check of
      your own, compare `tokenPlaces(entries, tokens)` with `[]`, because `expect(entries)` prints the stored values.
    - If such a check failed in a log that others can read, revoke the sessions of the accounts it used.
    - Run these tests with throwaway accounts only. The Playwright trace of a failed test records requests and answers,
      tokens included. If your gate runs these tests, CI uploads that trace.
83. Mobile apps: local data has one file per storage, and the web build of a mobile app (`--mobile --pwa` without `--web`)
    uses IndexedDB and localStorage. Before, a signed-in person saw "Could not open your local data." there, because Expo
    SecureStore does nothing in a browser and Expo SQLite refuses file names of more than 64 bytes.
    - All mobile apps: copy `mobile/src/record-store.ts` with its test and merge `app-shell.tsx`.
      `openAppPreferenceStore()` replaces `createAppPreferenceRecordStore(database)` and opens the database itself. Change
      the mock of `./record-store` in your tests of the app shell.
    - With sign-in: copy the new `device-storage.ts`, `partition-storage.ts` and `local-data-failure.ts`, and merge
      `delete-profile.ts`, `erasure-marker.ts`, `local-data.ts` and their tests. The persistence in
      `AuthenticatedLocalData` is a `TransactionalStorageStore<Item>` instead of an `ExpoSqliteStore<Item>`. If you added
      stores or migrations to `open`, move them into `openPartition`. If `baukit.toml` names a file for
      `mobile_local_data` under `[doctor.sources]`, change it to `mobile/src/partition-storage.ts`.
    - With the web build: copy the `*.web.ts` files and their tests, and add `@baukit/data-contracts-dexie`, `dexie` and,
      for the tests, `fake-indexeddb` to `mobile/package.json`, and the `.web.ts` entries to `mobile/knip.json`. Give each
      native store of your own a `.web.ts` file with the same exports. Remove the `wasm` line from
      `mobile/metro.config.js` and the headers `Cross-Origin-Opener-Policy` and `Cross-Origin-Embedder-Policy` from your
      host, unless something else of yours needs them.
    - Language, colors and other preferences that a browser saved start fresh. The old file stays in the private file
      storage of the browser until the person clears the data of the site, and a deletion of the profile does not reach
      it. The partition of a signed-in person never opened in a browser, so it holds nothing to move.
    - With sign-in: a deleted profile no longer leaves its language, colors and analytics choice on the device, on phones
      too. `deleteProfile` looked for the record under the account of the sign-in provider, but it has the ID of the
      profile. Now `erasePartition` in `local-data.ts` deletes it. A record that an earlier deletion left stays until the
      app is removed or the person clears its data.
    - If your app keeps preferences in the partition or already deletes them in the `erase` of its lifecycle, do not add a
      second delete. Then list the keys that your own code writes to AsyncStorage, SecureStore, localStorage and files.
      `erase` must delete every key of a person. A key without an owner, such as a draft, shows its content to the next
      person on the device, so put the profile ID in it or delete it at sign-out too.
    - When local data does not open or cannot be deleted, the app now sends a crash report, `Local data is blocked.`, with
      the names and codes of the errors. It has no profile ID and no database name.
84. Mobile apps with a web build: `react-native-web` ignores `accessibilityState`, so a screen reader in the browser did
    not hear which choice in the settings is active. Copy `mobile/src/settings/choice-group.tsx`. In components of your
    own, replace `accessibilityState={{ checked }}` with `aria-checked={checked}`, and `expanded` with `aria-expanded`.
    React Native turns both into the same state on Android and iOS. Do not turn `selected` into `aria-selected` on a
    button, link or menu item, where ARIA does not allow it. Add `aria-current` there on the web.
85. Web apps: set `@playwright/test` in `web/package.json` to 1.66.1 in the same commit as the new
    `web/scripts/playwright-image.sh`, and run `corepack pnpm install`. The script refuses an image whose version differs
    from the installed package. Chromium moves from 160 to 161 and WebKit to a newer build of 27.2, so compare your
    screenshot baselines and record the changed ones again. Move the Playwright image of a compose service or workflow of
    your own to the same version. If the suite stops at `--list` with "needs an import attribute", a workspace
    package that your specs load imports a JSON file. Write that import with `with { type: 'json' }`.
86. Mobile apps: a Maestro run now names the flows of `mobile/.maestro` that it leaves out, and stops when a generated one
    is among them. Before, a tag filter such as `--include-tags=android` or a fixed list could skip
    `navigation-back.yaml` or `screens.yaml`, and the gate stayed green.
    - From `mobile/scripts/qa/`, copy `run-maestro.sh`, `maestro-tags.py`, `maestro-waits.py`, `local.sh.example` and the
      new `maestro-left-out.py`. From `mobile/scripts/`, copy `back-flow.mjs`, `screens-flow.mjs` and their tests.
    - Run `pnpm run back-flow` and `pnpm run screens` in `mobile/`, and commit both flows. They now have the tags
      `android` and `ios`.
    - Check `mobile/scripts/qa/local.sh`. A tag filter in `qa_maestro_args` or in a Maestro config file must admit
      these tags. A list in `qa_maestro_flows` or `qa_maestro_shards` must name both flows, for each number of devices
      and each platform you run. Then run the flows once, because a flow that never ran may fail.
    - If another gate step runs such a flow, name it: `qa_maestro_left_out=(.maestro/navigation-back.yaml)`.
    - To run a single flow by hand through `run-maestro.sh`, set `BAUKIT_QA_MAESTRO_PARTIAL=1`.
87. Mobile apps with sign-in: on Android, Back from a page below a section, such as `/workspace/privacy`, closed the app
    when the app itself had opened the page from a link. That happens after a sign-in, after the app restores a stored
    session, and when Android names the link late. Back now shows the start page of the section first.
    - Copy `mobile/src/sign-in-return.ts` and the new `mobile/src/link-back.test.tsx`. If you changed the first file,
      replace `router.replace(route)` in `useSignInReturn` with `openLink(route)`, where `openLink` is `useOpenLink()`
      from `@baukit/navigation/expo-router`. Do the same where your own code opens a link.
    - The layout of each section needs `unstable_settings = { initialRouteName }`. A section without it has no start
      page below a linked page.
    - A copy of this fix with `withAnchor` can go. It adds `initial=false` to the address of the page, and Back passes
      the first tab when the tabs mount after the link. Worse, with a loading page inside `(tabs)/_layout.tsx` the tabs
      can store their own first state over the one of the section. The linked page is on the screen, but Back goes to
      the first tab. `useOpenLink()` puts the pages of the section into that first state.
    - Check how your root layout declares `(auth)` and `(tabs)`. In the template `Stack.Protected` hides `(tabs)` while
      nobody is signed in, so the router ignores the `/` that `+native-intent.ts` returns for the sign-in callback. A
      layout that always declares both opens the first tab at the callback, and that tab or the sign-in page can stay
      below the linked page. There, return `null` for the callback when `initial` is false. Keep `/` when `initial` is
      true, because then the callback starts the app.

## Upgrading to 0.51.4

[Upgrade a product](../guide/upgrading.md) explains how to bump the pins and how to render the fresh copy that
the steps name. A product on 0.51.0 applies the 0.51.1 steps below first, and a product on 0.51.2 or older also the
0.51.3 step. Take every file from the 0.51.4 render, also for those steps. "Strict" means a product with
`profile = "strict"` in `baukit.toml`. "Sign-in" means a product with `auth` in `baukit.toml`. `<app>` is the
product name, in file paths as well as in crate names, and `<APP>` is its prefix for environment variables.

Work through the parts in order. The numbers run through all of them.

### Build and gate

1. All products: bump the pins, install the 0.51.4 CLI and skills, and [copy the template-owned
   files](../guide/upgrading.md#copy-the-template-owned-files). `baukit check` fails until they match. Copy them in
   one commit, because the gate files and the emulator files call each other. In this release they are:
   - All: `docs/observability-lint.md`, `scripts/models-inductive.sh` and `scripts/repo-lint.sh`. Without "Strict"
     also `.github/workflows/ci.yml`.
   - Backend: in `scripts/`, `backend-image-smoke.sh`, `backend-image-smoke.test.py`, the new `caught_mutants.py`,
     `mutants.py`, `mutants.test.py`, `shared_postgres.py`, `check-release.sh`, `openapi-client.sh`, `promote.sh`
     and `release.sh`. With sign-in also `reconcile_keycloak.py`, `test-keycloak-theme-patches.sh`,
     `keycloak-theme.browser.mjs` and `tests/keycloak_theme_preferences.test.mjs`. The last two need the theme
     script of step 3.
   - Web: `scripts/with-loopback-network.sh`, `scripts/with-loopback-network.test.py`, and in `web/scripts/` the
     files `image-smoke.sh`, `playwright-image.sh`, `playwright-image.test.mjs` and `ui-explore.test.mjs`.
     In `web/e2e/explore/` also `properties.ts`, `stubs.ts`, `stubs.test.ts` and `vite.config.ts`. With the old
     `properties.ts`, an Escape without an open dialog made `make ui-explore` wait until its time was over and then
     pass. So a green run may have tested very little. Run it again after the copy, and expect findings that
     earlier runs missed.
   - Mobile: `.github/workflows/native.yml`, and in `mobile/scripts/qa/` the new `android-adb-relay.py`,
     `android-emulator.sh`, `android-host-lock.py`, `android-session.py`, `build-dependencies.sh` and
     `default-build-variant.py`, and the changed `android-adb.py`, `android-broker.sh`, `android-env.sh`,
     `android-sdk.sh`, `build-android.sh`, `build-ios.sh`, `install-maestro.sh`, `local.sh.example`,
     `run-maestro.sh` and `test_android.py`. Also the new `mobile/scripts/fresh-start-link.test.mjs`, together with
     step 29.
   - Strict: `docs/quality-gate.md`, `docs/gate-remote-hosts.md`, and in `scripts/` the files `quality-gate.sh`,
     `gate.py`, `gate.test.py`, `gate_admission.py`, `gate_counts.py`, `gate_counts.test.py`, the new
     `gate_keeper.py` and `gate_keeper.test.py`, `gate_locks.py`, `gate_locks.test.py`, the new `gate_processes.py`
     and `baukit_cli.py`, `gate_remote.py`, `gate_remote.test.py`, `gate_results.py` and `gate_results.test.py`. With
     a backend also `check-migrations-immutable.test.sh`.

   Bump `@baukit/api-runtime`, `@baukit/async` and `@baukit/sync-client` together, because code moved between them.
   A product with a path source to a baukit checkout also adds an override for `@baukit/api-runtime` next to the
   one for `@baukit/async` in `web/pnpm-workspace.yaml` and `mobile/pnpm-workspace.yaml`. Without it,
   `pnpm install` takes the package from the registry.
2. Strict backends: run this once, after you copied `scripts/quality-gate.sh`:

   ```sh
   cargo clean --manifest-path backend/Cargo.toml
   find . -name 'default_*.profraw' -delete
   ```

   The coverage build now has a folder of its own, `backend/target/llvm-cov-target`. Without the clean, binaries
   from the old gate stay instrumented and keep writing `default_*.profraw` files where they run. The new folder
   needs disk space for a second build of the backend. The HTML report stays in `backend/target/llvm-cov`.
3. Files that `baukit check` does not compare. Merge them by hand.
   - Mobile: the `e2e-android` and `e2e-ios` targets in `mobile/Makefile`, and in the root `Makefile` too when the
     product has a backend. With the old targets a stop signal can end the cleanup before the emulators are
     returned. The new cleanup calls `python3`.
   - Products without a backend: copy the root `.gitignore`, or add its lines to yours. They are `/.env`,
     `/.quality-gate/`, `__pycache__/` and `/.tools/`. Without them `git status` shows the gate's output.
   - Backends with a worker or without sign-in: `backend/tests/support/service_process.rs`, with a worker
     `backend/tests/worker_process.rs`, and without sign-in `backend/tests/api_process.rs`. The processes
     under test take ports that no other test gets. `free_loopback_address` now takes the addresses that are already
     in use, so change your own calls too.
   - Sign-in with Keycloak: `theme-preferences.js` in `keycloak/themes/baukit-accessible/login/resources/js/`, also
     in every other place that holds a copy of the theme. Without it, an app that asks for light mode on a device
     set to dark shows a sign-in page with white text on white. If your own theme has colors under
     `@media (prefers-color-scheme: ...)`, they still follow the device and not the app. Look at the page in both
     modes, each on a device set to the other one.
   - Sign-in with Keycloak in a browser: `web/src/sign-in/provider-client.ts` with the new `appearance.test.ts` next
     to it, and in a PWA without a web app `mobile/src/sign-in/browser-client.ts` with
     `mobile/src/web-sign-in-storage.test.ts`. Without them the sign-in page follows the device and not the mode of
     the app. If the product has its own web client, call
     `client.login({ stateDecoration: appearanceStateDecoration({ mode }) })` with the mode the app shows.
     The new `provider-client.ts` reads the mode from `web/src/settings/appearance.ts`. If your app keeps it
     elsewhere, leave that import out and pass the mode from your own store in `signIn`. If your app has only a
     light look, pass `mode: 'light'`, so that a device set to dark does not get a dark sign-in page. Without such
     a file, change the import in `appearance.test.ts` too.
4. Web and mobile: set `packageManager` to `pnpm@12.30.1` in `web/package.json` and `mobile/package.json`, add
   these lines to `overrides`, and then run `corepack pnpm install` in each app. Without the new pnpm osv-scanner
   fails on the critical GHSA-jg5c-8mvg-5wph. Run no `pnpm add` or `pnpm update` before you changed it. Without the
   overrides osv-scanner fails on GHSA-wp8c-jm64-5g84 and, in the mobile app, GHSA-rwwr-mcmf-whxp.
   - `web/pnpm-workspace.yaml`: `parse5@8: 8.1.1`
   - `mobile/pnpm-workspace.yaml`: `parse5@7: 8.1.1`, `parse5@8: 8.1.1` and `plist@3: 5.2.2`

   Set 12.30.1 everywhere the product names a pnpm version, also in a `mise.toml` pin and in the
   `packageManagerDependencies` of every `pnpm-lock.yaml`. `git grep -nE 'pnpm(@| = |.*: )' -- '*package.json' '*mise.toml'`
   and `git grep -nA6 packageManagerDependencies` list them. osv-scanner stays green with an old version there. Only
   the install with `--frozen-lockfile` fails, and the `tool-versions` step in a product that has it.

   In a product with `web/csp/script-inventory.json`, run `corepack pnpm run scripts:inventory` in `web/` after the
   install, and write a purpose for each new entry. The build can have new chunks, for example `assets/react.js`,
   and `web-build` fails for each one without a purpose.

   If a config plugin of yours calls `simple-plist`, a `<data>` value now reads as a `Uint8Array` instead of a
   `Buffer`, and writing skips `null` and `undefined` values.
5. Mobile: three edits outside the template-owned files.
   - `mobile/package.json`: set `react-native-screens` to `4.31.0` and add `"react-native-screens"` to
     `expo.install.exclude`. With 4.26.2 an Android app could die with SIGSEGV right after a cold launch. Without
     the exclusion `expo install --check` and `expo-doctor` fail, because Expo SDK 57 pins `~4.26.0`. Run
     `corepack pnpm install` and rebuild the native apps. On iOS 26 and newer, look at the screens with an opaque
     stack header, because 4.30.0 changed their layout and what `useHeaderHeight` returns.
   - `mobile/package.json`: change the `lint` script to `pnpm run routes && eslint . --max-warnings=0`. Without it,
     lint reports a needless type assertion in a fresh checkout until another script has generated the route types.
   - `osv-scanner.toml`: delete the entry for GHSA-c6wh-w8c3-cv3g. The advisory no longer covers the glob 7 of Jest
     29.
6. Backends: add `"Apache-2.0 WITH LLVM-exception"` to `allow` in `backend/deny.toml` and remove a local exception
   for it. Without it cargo-deny fails for a product whose dependencies include `pest`.
7. Backends with own code that uses these APIs: change it, or the build or the tests fail.
   - `baukit_auth::browser_session::erase_subject_browser_sessions` and the baukit-push functions
     `erase_owner_push_devices`, `erase_owner_delivery_claims` and `erase_owner_pending_receipts` take `&PgPool` or
     `&mut PgConnection`. Calls with `&pool` and `&mut *tx` compile as before. Pass `&mut *connection` for a pooled
     connection. A function of yours that is generic over `PgExecutor` names one of the two types.
   - In a transaction, open it with `pool.begin()`, keep it at `READ COMMITTED` and erase one subject. Call the
     push functions before you delete the owner row. The other order can deadlock with a running registration.
   - An own `JobStore`: `record_failure` returns `None` for a retryable failure of a job with a cancellation
     request and leaves the job as it is. `assert_job_store_conformance` fails until it does. Code that calls
     `record_failure` itself calls `cancel` after such a `None`. Otherwise the job ends `cancelled` only when its
     lease expires.
8. Web and mobile apps with network code or tests of their own:
   - A mock of `expo-network` needs `addNetworkStateListener`, or the tests fail.
   - `trackNetworkConnectivity` moved to `@baukit/async`. An import from `@baukit/api-runtime` still works.
   - Do not treat `isInternetReachable: false` as offline in own code. A device can report it on a network that
     reaches your backend.
9. Web apps with sign-in and `web/e2e/stack/`: every test now signs in a user of its own. Copy
   `web/e2e/playwright.stack.config.ts` and, in `web/e2e/stack/`, the new `signed-in.ts` and `signed-in.spec.ts`,
   and `session.ts`, `session.spec.ts`, `sync.spec.ts`, `global-setup.ts` and `global-teardown.ts`. Then change
   your own stack specs:
   - Import `test` from `./signed-in`. A test that needs a token signs in a user of its own.
   - Remove every `storageState`, the project `desktop-chromium-auth`, and your uses of `storageStatePath`,
     `writeCookieOnlyStorageState`, `refreshSessionAccessToken` and `E2E_STACK_STORAGE_STATE`. They are gone.
   - Delete `web/test-results/stack-auth-state*.json`. The files hold session cookies.

   To check, search `web/e2e` for `storageState` and `STORAGE_STATE`. Nothing may be left. Then run the
   `full-stack-e2e` step.
10. Strict web products with `quality.critical_paths`: keep the projects `webkit-desktop-critical` and
    `mobile-safari-critical` in `web/e2e/playwright.config.ts`. `webkit-repeats` runs the critical specs in them
    unless `playwright` did so in the same gate run. Specs and `@logic` tests that never ran on WebKit now run there
    and can fail, so run the step once before you merge the upgrade. If you raised limits of the Playwright
    container yourself, remove that. Its process limit and CPUs now follow the number of workers, and
    `BAUKIT_PLAYWRIGHT_CPUS` sets the CPUs.
11. Strict products with own gate steps or hooks, in `scripts/quality-gate.local.sh` or a script that it calls:
    - `BAUKIT_GATE_RUST_PACKAGES` is now `all`, `none` or a list of package names. A step that reads an empty value
      as "every crate" has to handle the two words:

      ```sh
      case "${BAUKIT_GATE_RUST_PACKAGES:-all}" in
        all) set -- --workspace ;;
        none) count empty "no crate changed"; return ;;
        *)
          set --
          for package in $BAUKIT_GATE_RUST_PACKAGES; do set -- "$@" --package "$package"; done
          ;;
      esac
      ```

    - In a gate step, pnpm fails instead of installing missing packages. Only `mobile-install` writes
      `mobile/node_modules`. Move an install from another step there, and let an own `qa_install_dependencies` in
      `mobile/scripts/qa/local.sh` install nothing while `BAUKIT_GATE_STEP` is set.
    - The gate holds `mobile/.qa/native-build.lock` around `mobile-install`, also around your own
      `step_mobile_install`. Remove a lock on that file from the function, or it waits for itself.
    - Remove a `CARGO_TARGET_DIR` that you set in `models/verify.toml` or in the gate only to keep your crates out of
      the baukit CLI's build folder or away from the coverage build. The gate now starts the CLI through
      `scripts/baukit_cli.py`, and its commands see your own `CARGO_TARGET_DIR`, or none.
    - A script of yours that searches the repository lists the files with `git ls-files`. A plain `find` also reads
      the copies of the source that a mutation test makes.
12. Strict web and mobile products: move files that only a Jest or Playwright configuration imports. Otherwise an
    affected gate can pass without a test run after you change one.
    - Jest: directly in `mobile/`, in `mobile/src/test/` or in a `__mocks__` directory.
    - Playwright: directly in `web/e2e/`.

    A change to a file there runs every test.

    `baukit-format` and `baukit-lint-audit` now also check new files that Git does not track yet. Format them, or add
    them to `.gitignore`.
13. Strict backends with tests that change the PostgreSQL server itself, for example by creating a role: start that
    test with `PostgresTestOptions::new().with_own_container()`. A test that fails without the mutant now fails the
    `mutants` step. The step also fails when it tests no mutant twice in a row. Then run `make mutants-diff`, or
    raise `first_run` under `[quality.mutants_budget_seconds]` in `baukit.toml`.
    A mutation run now also fails when the unmutated code does not build, for example because a private dependency
    is not reachable. Entries in `.mutants/progress.json` from earlier releases no longer count, so the next run tests
    those mutants again, and you do not need to delete the file.
14. Mobile products with own QA settings, in `mobile/scripts/qa/local.sh`, flows and environment files:
    - Replace `MAESTRO_SHARD_ID` with `BAUKIT_QA_SHARD_ID`, from 1, or `BAUKIT_QA_SHARD_INDEX`, from 0. Maestro sets
      its own variable to 1 in every shard, so all shards take the same user. For one user per shard, use the
      `qa_maestro_env` hook from `local.sh.example` and add the users to the realm.
    - Remove `BAUKIT_QA_APK_VARIANT=release` and `BAUKIT_QA_IOS_CONFIGURATION=Release` if you set them only for
      `expo-dev-client`. The scripts now pick the release variant for such an app.
    - Remove `org.gradle.jvmargs` from `qa_gradle_args` unless it is larger than `-Xmx4096m` and
      `-XX:MaxMetaspaceSize=1536m`. Your value replaces the new default.
    - Sign-in with Keycloak: keep `KC_HOSTNAME` in `compose.yaml` on `localhost`, and request tokens in your own
      tools through `localhost` too. The token of the Maestro sign-in names that issuer, and the backend refuses
      another one.
    - Sign-in: remove a hook that raises `accessTokenLifespan` for long runs. A hook that turns the sign-in without
      a browser off sets `qa_session_bootstrap=0` and calls `prepare_qa_session_bootstrap`. `qa_bootstrap_args` is
      gone.
15. Mobile products that read Maestro's output or set its deadline:
    - `maestro-output.log` is gone. Each flow writes `maestro-output-<flow>.log`, on several devices in
      `shard-<index>/`.
    - There is one JUnit file per flow. With `--output reports/run.xml`, the flow `smoke` writes
      `reports/run-smoke.xml`, on several devices `reports/run-shard-0-smoke.xml`. Read all of them with a pattern
      such as `reports/run-*.xml`, and delete the old ones before a run. A flow that did not finish writes none, so
      take the result from the exit status.
    - `--format` without `--output` is refused.
    - `BAUKIT_QA_MAESTRO_DEADLINE_SECONDS` limits each flow, no longer a whole shard. Lower a value that you raised
      for a shard, or a flow that hangs holds the gate that long.
16. Mobile products with Android emulators in the gate, in own scripts or on a shared host. The first boot after the
    update is a cold boot.
    - Remove `BAUKIT_QA_ANDROID_POOL_BASE_PORT` if you set it as a workaround. The pool now picks free ports from
      5554 to 5585 itself. The ADB port plus 10000 and plus 20000 must be free too, or the start stops and names the
      port.
    - Strict: add own gate steps that start emulators to `quality.emulator_steps`. Without that, your step waits for
      the emulator lock that its own gate holds, until the wait runs out. A step that already takes the resource
      `android` counts without it.
    - Strict: a step that runs an emulator in Docker sets the container label `baukit.emulator-session` to
      `BAUKIT_GATE_EMULATOR_SESSION`, and creates a file of that name in
      `${XDG_CACHE_HOME:-~/.cache}/baukit/emulator-containers` before it starts the container. Without both, the
      gate does not find the container when it stops.
    - A script of yours that runs `android-env.sh` sets `BAUKIT_QA_DEVICE_OWNER_PID` to the process that uses the
      emulators. Its claim on them ends with that process.
    - One project at a time runs local emulators on a host. Another one waits up to 3600 seconds, or 7200 in the
      gate, and `BAUKIT_QA_ANDROID_HOST_LOCK_WAIT_SECONDS` changes both. After a plain `make qa-android`, run
      `make qa-android-down` when you are done. Otherwise others wait until your terminal closes, or without a
      terminal for up to an hour.
    - If your gate starts fewer emulators than `qa_maestro_shards` has shards, the start stops. Set
      `BAUKIT_QA_ANDROID_EMULATORS`, or assign the flows with the `qa_maestro_flows` hook.
17. Strict products with an app and a backend: plan for longer gates. After a change to backend code, the gate no
    longer takes an older pass of `android-e2e` from the cache, because the app talks to that backend. The next full
    gate boots the emulators again. If the step is in `release_only`, the next `--tier release` run does. The same
    holds for `full-stack-e2e`, and for `webkit-repeats` with a `webkit_config`.

### Database

18. Backends with sign-in: copy `backend/migrations/0027_identity_erasure_cancelled_job.sql` under your next free
    number. sqlx refuses two migrations with one version, and a platform product can already have a
    `0027_platform.sql`. The fresh render of 0.51.4 calls that one `0028_platform.sql`, the one of 0.52.0
    calls it `0032_platform.sql`, and the one of 0.53.0 calls it `0036_platform.sql`. Keep your file and its path in
    `baukit.toml`, and do not copy the render's. Apply the migration before the new binary starts. Without it, an
    account deletion whose job somebody cancels stays `pending` for ever. The migration also repairs deletions that
    are already stuck. It treats every pending deletion without a pending or running job as stuck. That is right for
    `ErasureService::erase`, which writes both in one transaction. If your code creates the job later than the
    operation, leave the last `UPDATE` out of your copy, or it marks deletions that are under way as failed. Then
    list the ones that need work:

    ```sql
    SELECT operation.id, job.id AS job_id
    FROM erasure_operations AS operation
    LEFT JOIN job_outbox AS job
        ON job.job_type = 'identity.account.delete'
        AND lower(job.payload->>'operationId') = operation.id::text
    WHERE operation.state = 'failed';
    ```

    A row with a `job_id` is repaired by [requeueing the job](../guide/jobs.md#requeue-failed-jobs). A row without
    one has no job left, so delete that account at the identity provider by hand.
19. Backends that store credentials, push devices or API tokens with baukit: check that `baukit_credentials`,
    `push_devices`, `push_pending_receipts`, `push_delivery_claims` and `api_tokens` have a foreign key to your
    owner table with `ON DELETE CASCADE`. If one is missing, add it in a migration of your own. Without it, a
    request or a send that ends after an account deletion can write a row of the erased user again. [Tables that
    need a foreign key](../guide/privacy.md#tables-that-need-a-foreign-key) has the details. A product whose push
    owners have no such table calls `with_device_check()` on its `PostgresDeliveryClaimStore`.
20. Platform products with sign-in: erase and fence the hub's subject `<identity_domain>|<sub>`. Without this step
    the product still builds, but an account deletion in hub mode leaves the entitlement rows of the user, and a
    late `entitlements.changed` event can write one again. Merge these parts from the fresh render together:
    - `backend/crates/<app>-postgres/src/lib.rs`: `PostgresProfileErasure` with `with_identity_domain`,
      `suite_subject` and `further_subjects`, and the loop over both subjects in `erase`. If your identity provider
      keeps the suite ID in another claim, return the subject of your own mapping.
    - `backend/crates/<app>-bin/src/platform.rs`: `compose` and `compose_with` take the `PostgresErasureStore` as
      third argument and pass it to `PostgresEntitlementCache::with_erasure_fence`. `product_erasure` is new.
    - `backend/crates/<app>-bin/src/compose.rs`: the new argument in the call of `platform::compose`.
    - `backend/crates/<app>-bin/src/bin/api.rs`: `product_erasure(&config.product)` in place of
      `PostgresProfileErasure::default()`.
    - `backend/tests/`: `hub_erasure.rs` with its `mod` line in `main.rs`, `organization_membership.rs`,
      `platform_integration.rs`, and in `conformance.rs` the `pub` on `AUDIENCE` and `composed_router`.
    - `docs/platform.md`.

    Then look in `platform_entitlement_cache` for subjects of accounts that you erased earlier, and delete those
    rows. Code that reads only the cache calls `Entitlements::current` once after a new onboarding. Until then the
    cache has no row for a user who was erased before, and events create none.

21. Products in hub mode with an `EntitlementCache` of their own: implement `store_after` and
    `store_after_in_context`. The defaults compile and keep the old behaviour, so an account that buys after a time
    without a plan stays without it: reads answer `503` until the hub's revision catches up. To find such a cache, run
    `git grep -nE 'EntitlementCache for' -- backend`. [Implement `store_after` in your own
    cache](../platform/platform-receiver.md#implement-store_after-in-your-own-cache) has the rules and the SQL. A
    cache that wraps another one passes both calls on. Then enable the `platform-conformance` feature of
    `baukit-test` in your dev-dependencies and call `check_entitlement_cache_conformance` with your cache in a
    database test.

    With `PostgresEntitlementCache` or `InMemoryEntitlementCache` there is nothing to do. A stuck account gets its
    plan with the next event, or with the first read after its free snapshot expires, at most 60 seconds later.

### Behaviour

These steps fail no check when you leave them out, except where the step says so.

22. Web apps with sign-in: copy the sign-in files. With the old files a sign-out that the server refuses still looks
    done, and the account is signed in again after a reload. A deleted account can also leave its local data behind.
    The files call each other, so take all of them from the fresh render in one commit and merge your own changes
    back into the screens and the text files.
    - In `web/src/`: `App.tsx`, `app-panels.tsx`, `api-session.ts`, `auth-session.ts`, `authenticated-api.ts`,
      `delete-profile.ts`, `identity-panel.tsx`, `local-data.ts`, `profile-menu.ts`, `settings/copy.ts`,
      `styles.css`, `localization/en.ts`, `localization/de.ts`, `sign-in/port.ts` and `sign-in/provider-client.ts`.
    - Their tests in `web/src/`: `App.test.tsx`, `accessibility.test.tsx`, `account-erasure.test.tsx`,
      `api-session.test.ts`, `api.test.ts`, `app-panels.test.tsx`, `authenticated-api.test.ts`,
      `consent-startup.test.tsx`, `local-data.test.tsx` and `profile-menu.test.ts`. With Clerk also
      `sign-in/production.test.ts`.
    - `web/docs/local-data-retention.md`. With a backend also `web/e2e/faults/refresh-cancel.spec.ts`. Its old
      version reloads once and can meet a `503` that the session now answers while a refresh is reserved.
23. Mobile apps with sign-in: copy the sign-in files, for the same reasons and in the same way as in step
    22.
    - In `mobile/app/`: `_layout.tsx`, `(auth)/sign-in.tsx`, `(tabs)/_layout.tsx`, `(tabs)/index.tsx` and
      `(tabs)/profile.tsx`.
    - In `mobile/src/`: `api-session.ts`, `auth.ts`, `authenticated-api.ts`, `delete-profile.ts`, `local-data.ts`,
      `next-account.ts`, `preference-sign-out.ts`, `profile-failure.tsx`, `profile-menu.tsx`, `server-profile.ts`,
      `settings/copy.ts`, `localization/en.ts`, `localization/de.ts`, `sign-in/port.ts` and
      `sign-in/qa-bootstrap.ts`. If the product has `sign-in/browser-client.ts`, that file too.
    - Their tests in `mobile/src/`: `account-erasure.test.tsx`, `api-account-switch.test.ts`, `api-session.test.ts`,
      `authenticated-api.test.ts`, `authenticated-layout.test.tsx`, `local-data-blocked.test.tsx`,
      `local-data.test.tsx`, `oidc-auth.test.tsx`, `preference-sign-out.test.ts`, `profile-navigation.test.tsx`,
      `server-profile.test.tsx`, `sign-in-layout.test.tsx`, `tab-layout.test.tsx` and
      `sign-in/qa-bootstrap.test.ts`. With Clerk also `sign-in/production.test.tsx`. With
      `sign-in/browser-client.ts` also `sign-in/browser-client.test.ts` and `web-sign-in-return.test.tsx`.
    - `mobile/docs/local-data-retention.md`.
24. Web and mobile apps with sign-in code or tests of their own: search them for these calls.
    - Close local data and mark the app signed out in `logout({ onSignedOut })`, not before or after `logout()`.
      `logout()` rejects with `logout_failed` when the session goes on. Show an error then and keep the account. It
      can take 45 seconds, so show that it runs and disable the button.
    - Read `hasCallback()` before `handleCallback()` and show "Finishing sign-in" until that call settles, up to 65
      seconds. It can reject with `token_exchange_failed`. Show an error and keep the account from before.
    - Pass `erased` to `clearSession({ reason: 'profile_erased', erased })`. In `onProfileErased` it is
      `{ profileId: context.subject, account: context.refusedAccount }`. Without it other tabs sign out but keep the
      local data.
    - `setApiSessionSubject` is gone from `api-session.ts`. Call `endApiSession()` in the tick in which the session
      ends and `confirmApiSession()` before you load the profile.
    - A request fails with the code `account_changed` once another account is signed in. Test for it with
      `isAccountChangedError`, show `status.accountChanged` and load the data again.
    - Leave `account` out of `useSessionPersistence` when a profile can have several logins, when a login can move
      to another profile, or when the access tokens have no `sid`. A Clerk JWT template has none unless you add it.
      Otherwise one login's deletion can remove the data of another.
    - Do not clear `localStorage` to sign out. It signs each tab out at its next refresh, and the session at the
      backend goes on.
    - Mocks: a mocked `./auth` in the web app needs `hasCallback: () => false`. A mocked Clerk web SDK needs
      `addListener`, `navigate` and `client: { signedInSessions: [] }`, and a mocked Expo `useClerk` needs `client`.
25. Products with MCP: decide whether clients ask for write access at the first sign-in. The first `401` and
    `scopes_supported` now name only the scopes of read-only tools, resources and prompts, plus
    `mcp.required_scopes`. A client then does not see your write tools until it signs in with their scopes. To ask
    for them from the start, call `with_initial_scopes(["items:read", "items:write"])` on `McpServices` with your
    scopes. The router does not start when one belongs to no tool, resource or prompt. With Keycloak, add each write
    scope to the optional client scopes of the MCP client. [Scopes at first
    contact](../guide/mcp.md#scopes-at-first-contact) explains the rule.
26. Backends with own job handlers: a handler that wraps another one forwards
    `JobHandler::finishes_despite_cancellation`. Without it, a cancelled account deletion is cut off although the
    provider may already have deleted the account. Copy `backend/tests/support/outbound_job.rs`, which does it.
27. Backends with own transaction, erasure or credential code:
    - Put own authenticated routes inside `with_write_fence`, as the generated router does. Consent decisions, suite
      links and entitlement rows are fenced only there. The database user of the erasure store's pool needs write
      rights on those tables. Do not call `PostgresConsentStore::record` or a suite link function while a fenced
      write of the same request is open. It waits until `lock_timeout`. [Guard every
      request](../guide/privacy.md#guard-every-request) shows both.
    - A hook that gets a transaction from baukit, such as `ProductErasure`, an audit sink or a `SuiteEventApplier`,
      returns database errors and does not end the transaction. baukit now fails the operation instead of reporting
      a success that PostgreSQL rolled back. Replace a nested sqlx `begin` on such a connection with
      `baukit_core::savepoint::Savepoint`, from the feature `sqlx-postgres`.
    - Call `PostgresCredentialVault::erase_owner_credentials` in `ProductErasure` when `baukit_credentials` has no
      foreign key. A refresh job stores with `store_in` inside `begin_guarded_write`, as in [Jobs and
      refreshes](../guide/privacy.md#jobs-and-refreshes).
    - `KeySetCache` needs a Tokio runtime with time enabled, or the first fetch panics. `#[tokio::main]` enables it.
28. Backends with alerts on log lines: "JWKS fetch failed" replaces "JWKS refresh failed; serving the stale key
    set". An outage of the key set now logs one error line per fetch, or per minute and cause. Before, each request
    logged one. Alert on the rate of `5xx` answers, not on the number of lines.

### Links and tabs in the mobile app

29. Mobile apps: open the link that starts the app, and only once. Without this step a link that starts the Android app
    can end on the start screen, and a link that arrives while nobody is signed in is lost. Android can also open an old
    link again after it ended the app in the background.

    All mobile apps:
    - Copy `mobile/plugins/with-fresh-start-link.cjs` and `mobile/scripts/fresh-start-link.test.mjs`. Add
      `'./plugins/with-fresh-start-link.cjs'` after `with-data-protection.cjs` in `mobile/app.config.ts` and the test to
      `test:scripts` in `mobile/package.json`. Then prebuild again.
    - If the prebuild stops, or you keep your own `mobile/android`, add the import and the two methods of the plugin to
      your `MainActivity`, call `dropUsedStartLink(savedInstanceState)` right before `super.onCreate`, and remove the
      plugin.

    Mobile apps with sign-in:
    - Copy `mobile/src/opened-link.ts`, `opened-link.test.ts`, `cold-link.test.tsx`, `link-query.test.tsx`,
      `callback-return.test.tsx` and `session-restore.test.tsx`.
    - `mobile/app/+native-intent.ts`: take the file of the render. Then move the code of your own that maps a path to
      another one into `redirectPath`. Keep `redirectSystemPath` as it is, with its calls of `rememberStartLink` and
      `rememberLaterLink`. For a link that Android reports late, `redirectPath` runs twice, first for the start
      screen and then for the link. Code that sends or counts something goes to the end of
      `redirectSystemPath`, right before its `return`. There it does not see a late link. Code that keeps a value of
      the link for a later screen, such as an invitation token, stays in `redirectPath`, or a late link loses the
      value. It has to give the same result when it runs twice, and when Android reports an old link again.
    - With Clerk, a file of your own has to treat Clerk's callback `clerk://<package>.hosted-callback` like the OIDC
      callback. Without it, Expo Router opens the callback as a screen and shows "Unmatched Route" after a sign-in on
      Android. The render returns `/` for both, with the line for `CLERK_CALLBACK`. If your code does more for the OIDC
      callback, such as keeping a pending link, a return route or an invitation, send the Clerk callback through the same
      code, or a sign-in with Clerk loses that value. Do this in the function that handles the OIDC callback, right after
      the check of `applySignInRedirector` and before every other mapping. The address still has its scheme there.
      `useSSO` and `useOAuth` of `@clerk/expo` come back to the app's own scheme instead, by default with the path
      `sso-callback` and `oauth-native-callback`. If your app uses one of them, treat its callback, or the
      `redirectUrl` that you pass, in the same way, unless you have a screen for it.
      `callback-return.test.tsx` renders the layout of the template. If your layout differs much, do not copy it. Add
      the Clerk callback next to the OIDC one in your own link tests.
    - `mobile/src/sign-in-return.ts`: take the file of the render and drop a workaround of yours for links that open
      the start screen. Put only your other changes back. A rule of yours for the screen after a restored session
      belongs into `startRoute`. Leave the order of the effect in `useSignInReturn` as it is. Do not keep your old
      version. It never empties the kept link, and the next account could open it.
    - `mobile/src/routes.ts`: keep your file. Check that `LINKABLE_ROUTES` names every screen that a link opens. A
      link to another screen opens the start screen after the sign-in, and nothing reports it.
    - If your start screen `/` redirects to another screen, a late link does not open.
    - A late link, and a link that waited for the session, open their screen with the query of the link and without its
      fragment. A screen that reads a one-time code from the link can be in `LINKABLE_ROUTES`. It gets the code once.
      The app keeps the query in memory only, until the screen is open or the session ends. Do not log or store
      `href` of `OpenedLink`.
    - `useSignInReturn` replaces no screen before the navigator of the root layout has rendered. Until then Expo Router
      still opens the link by itself. Do not call `router.replace` for the link yourself.
    - Call `useSignInReturn` in a component that stays mounted during a sign-in, above every provider that mounts
      anew for an account and above every loading screen that takes the place of the navigator. A hook that mounts
      anew forgets that nobody was signed in, and the link is lost.
    - `mobile/app/_layout.tsx`: call `useLinkForOneAccount(showsScreens)` in `AuthGate`, as in the render. Tests that mock
      `./sign-in-return` need `useLinkForOneAccount: jest.fn()`. Tests that mock `expo-router` and render the layout
      need `useNavigationContainerRef`.

    To check, run `corepack pnpm exec jest src/callback-return src/cold-link src/link-query src/opened-link src/session-restore src/native-intent`
    in `mobile/`.

30. Mobile apps with sign-in: close the screens of one account before the next one sees them. When another account
    signs in and the one before never signed out, its screens stay open with their parameters. Copy `useAccountGuard`
    from `mobile/src/next-account.ts` and `mobile/src/account-switch.test.tsx`. In `AuthGate` in
    `mobile/app/_layout.tsx`, pass `showsScreens` to `useLinkForOneAccount` and as `signedIn` to `AppNavigator`, as in
    the render. Keep `signedIn` for the consent and the profile. If your route guard lives elsewhere, use the hook
    there. To check, run `corepack pnpm exec jest src/account-switch src/cold-link` in `mobile/`.

    The fixes for Back between tabs come with the new version of `@baukit/navigation`.

### Database connections

31. Backends that build a PostgreSQL pool of their own: give it the rule for connections that no longer answer. When a
    timeout or a disconnected client drops a query, a pool from `baukit_ops` now closes its connection after
    `statement_timeout` plus 5 seconds. That is 34 seconds by default, and 605 in the generated worker, whose
    `statement_timeout` is the job timeout. In a pool of your own, a connection that the network dropped can keep its
    place until the process restarts. To find out whether you have one:

    ```sh
    git grep -nE 'PgPoolOptions|PgPool::connect|after_release' -- 'backend/*.rs' ':!*/tests/*'
    ```

    Hits in `#[cfg(test)]` code do not matter. Without another hit there is nothing to do. For each other hit:
    - Build the pool with `baukit_ops::connect_pool(&config.database)`, or start from `baukit_ops::pool_options` and
      add your settings. `config.database` is a `baukit_config::DatabaseConfig`. Pass it to a function that takes only
      the URL today, and add `baukit-config.workspace = true` to that crate if it is missing:

      ```rust
      let pool = baukit_ops::pool_options(&config.database)
          .max_connections(4)
          .connect_with(baukit_ops::connect_options(&config.database)?)
          .await?;
      ```

    - `pool_options` sets `after_release`, and a callback of your own replaces it. Move your code to `before_acquire`
      or `after_connect`, or wait in your callback for `connection.flush()` with a time limit first.

    Three connections keep their place longer, also in a pool from `baukit_ops`. One that the network drops right
    after its last answer, and one whose statement is larger than the socket's send buffer, stay until TCP gives up,
    on Linux after about 15 minutes. One that a task of your own waits on without a time limit stays as long as the
    task waits.

### Local stack in compose.yaml

`baukit check` does not compare `compose.yaml`. Merge these parts from a fresh render of your own `baukit.toml`,
so that the ports are yours.

32. Backends with sign-in: set `start_period: 300s` in the health check of `keycloak`, and copy
    `scripts/reconcile_keycloak.py`. Without them `docker compose up --wait` can give up on a busy host while
    Keycloak still starts. Remove a retry or a longer timeout of your own around the Keycloak start.
    Also copy both `KEYCLOAK_IMAGE` defaults, in `keycloak` and in `trace-net`. They move from Keycloak 26.8.2 to
    26.8.4, which fixes an account takeover and other security issues. If you run your own Keycloak, move it too and
    read its [upgrading guide](https://www.keycloak.org/docs/26.8.4/upgrading/) first. A realm with the client policy
    executor `secure-redirect-uris-enforcer` no longer treats `localhost` as a loopback address.
    - `scripts/reconcile_keycloak.py` needs `manage-realm` when it changes the default client scopes of the realm.
      `manage-clients` is no longer enough. The server administrator of `compose.yaml` has both.
    - Keycloak now checks all protocol mappers of a client when it creates or updates the client. If the script fails
      with a `400`, correct or remove the mapper that the message names.
    - "Forgot password" sends one mail in 30 seconds to the same user. A test that asks for a second one waits in vain.
33. Backends: copy the whole `trace-net` service. In `trace-api`, set the condition of `trace-net` under
    `depends_on` to `service_healthy`. With sign-in, `trace-net` now forwards to Keycloak with a small Java program
    in the Keycloak image. An own `KEYCLOAK_IMAGE` needs Java 21 or newer with its compiler, `sh`, `bash` and `cat`.
34. Backends with MCP: copy `backend-migrate` and `backend` in the same commit as `trace-net`. The API joins the
    network of `trace-net`, which publishes its ports. With the old services, `docker compose --profile backend up`
    starts the API without a migrated database.
    - With sign-in, clear `<APP>__AUTH__IDENTITY_ADMIN_BASE_URL` in `.env` if it names the host `keycloak`. The API
      takes plain HTTP only for a loopback address, and `trace-net` forwards that address.
    - To check, run `docker compose --profile backend up --build` and wait until `backend` is healthy.
    - After `trace-net` restarts, run `docker compose up --force-recreate` with the same profile. The other services
      stay in its old network until then.
35. Backends with different `host` and `container` ports in `[ports]` of `baukit.toml`: set `<APP>__HTTP__PORT` and
    `<APP>__OPS__PORT` in `backend` and `trace-api` to the container ports. A worker in `compose.yaml` takes the ops
    port plus 1, a second one plus 2. Publish `host:container` on `trace-net`. `baukit doctor` fails when the API
    does not listen on the port that `compose.yaml` publishes for it.
36. Backends with code that matches on `baukit_trace::TraceError`: `InvalidKey` and the new field `fault` of
    `InvalidName` hold a `TextFault` in place of the rejected text. Change the patterns, or the build fails.

### Browser sessions

37. Backends with browser sessions: wait on shutdown until refreshed tokens are stored. Without this step the
    product still builds, but a stop while the database is away can sign users out. Merge these parts from the fresh
    render:
    - `crates/<app>-bin/src/browser_session.rs`: call `state.pending_rotations()` before
      `browser_session::router(state)` takes the state, and return the handle with the router. Copy
      `end_background_work` with its test, and export it from `lib.rs`.
    - `crates/<app>-bin/src/compose.rs`: carry the handle to the binary in `ComposedApi.pending_rotations`. If
      clippy then finds a function there too long, copy `rate_limits` too.
    - `crates/<app>-bin/src/bin/api.rs`: call `end_background_work` after the listeners stopped and before the
      PostgreSQL pool closes, in place of the waits for `tasks.join()` and the erasure task. It waits for these and
      for `stored()` at the same time and reports errors afterwards. A task that fails or never ends then takes no
      time from the tokens, and the wait ends with the drain budget. Copy `bind_listeners` and its call too, or
      clippy fails with `too_many_lines` in `serve`.

    [Sessions during a database outage](../guide/auth.md#sessions-during-a-database-outage) lists what still signs a
    user out.
38. Backends with browser sessions: check these settings and your own code. Requests and purges on a dead connection
    now fail instead of waiting without an end.
    - Give the API's pool at least 2 connections, better 5. With one, a database outage can sign users out.
    - Leave room in `max_connections` of PostgreSQL. A process with a pool of 10 can leave 18 more connections behind
      when commits hang.
    - Session transactions set their own `lock_timeout` of 20 seconds and `idle_in_transaction_session_timeout` of 10
      seconds or more. Your pool's values no longer apply there, so a request can wait 20 seconds for a lock instead
      of 5.
    - Code that calls `erase_subject_browser_sessions` on a pool: SQLSTATE 55P03 means that nothing was deleted, and
      you can call it again. An I/O error after 25 seconds leaves open whether the deletion happened. Call it again
      on a new connection. In your own transaction your own limits stay.
    - A read of the data keys gives up after 5 seconds in the credential vault, and after 10 seconds in a session
      request, or 3 inside its transaction. The request answers `503`. A purge batch gives up after 5 minutes, and the
      next maintenance run goes on.

### Optional

39. Optional, web and mobile apps without sign-in: `settings/copy.ts`, `styles.css`, `app-panels.tsx`, its test and
    `localization/en.ts` and `de.ts` differ from the fresh render, because they share the texts of the sign-in. The
    app works the same without them. Merging them keeps the next comparison with a render short.
40. Optional: if `make keycloak-theme-browser-test` now and then fails with `ERR_NETWORK_CHANGED`, run it as
    `KEYCLOAK_BROWSER_RUNNER=<baukit>/scripts/loopback_relay.py make keycloak-theme-browser-test`, where `<baukit>`
    is a checkout of baukit 0.51.4. The browser then runs in a network of its own. This needs Linux with
    unprivileged user namespaces.
41. Optional: remove a nested `Stack` layout that you added because a `useGoUp` button did nothing on a screen below
    `Tabs`. The new `@baukit/navigation` works without it.
42. Backends that enable the `float_roundtrip` feature of `serde_json` themselves: remove it. baukit enables it now,
    and decimals keep their last digit without a change of yours. If you compare a stored fingerprint of a parsed
    body for idempotent requests, a retry that was sent before the upgrade and repeated after it can get one `409`
    when it holds a long decimal.

### Hosts and platforms

These steps are for the people who run them, not for products.

43. Hosts and platforms, not products:
    - If you keep your own `alertmanager-routing` Secret, add `k8s_ns_name` and `ka_target_namespace` to `group_by`
      of the security-pager and security-tickets routes. Without them a burst of alerts in one namespace hides those
      of another, and the lint fails.
    - The `keycloak` base moves to Keycloak 26.8.4. The server updates its database when it starts, so take a backup
      first.

## Upgrading 0.51.2 to 0.51.3

1. Strict products with `web/`: the copied `scripts/gate.py` gives Playwright at most 4 workers instead of 8. To
   keep 8, set `E2E_WORKERS = 8` under `[gate.worker-caps]` in `baukit.toml`.

## Upgrading 0.51.0 to 0.51.1

[Upgrade a product](../guide/upgrading.md) explains how to bump the pins and how to render the fresh copy that
the steps name. A product on 0.50.0 applies the 0.51.0 steps below first. "Strict" means a product with
`profile = "strict"` in `baukit.toml`.

1. Bump the pins and install the 0.51.1 CLI and skills. Copy the template-owned files listed by
   `baukit check template-files` from the fresh render, then run `baukit check template-files --update`.
2. Strict products: the copied `scripts/gate_remote.py`, `scripts/gate_remote_host.py`, `scripts/quality-gate.sh`
   and `docs/gate-remote-hosts.md` add `BAUKIT_GATE_REMOTE=prefer` (send remote-capable steps to a free host
   immediately) and keep warm Cargo and pnpm caches on remote hosts.
3. Web products: copy `web/scripts/serve-dist.mjs`, `web/scripts/serve-dist.test.mjs`,
   `web/scripts/playwright-image.sh` and update `web/e2e/playwright.config.ts` to serve `web/dist` through `node
   scripts/serve-dist.mjs` instead of `vite preview`. In `web/package.json`, add `scripts/serve-dist.test.mjs`
   to the `test:scripts` entry. Products with auth and a backend also copy `web/e2e/playwright.stack.config.ts`
   and, in `web/e2e/stack/`, `global-setup.ts`, `global-teardown.ts`, `session.ts` and `sync.spec.ts`. The
   global setup signs in once and writes a cookie-only `storageState`, which every spec but `sign-in.spec.ts`
   and `session.spec.ts` starts with.
4. Mobile products: copy the updated `mobile/scripts/qa/` scripts for `Debug`/embedded-JS default QA builds
   (`x86_64` on Android, `FORCE_BUNDLING=1` on iOS), shared Gradle/ccache/CocoaPods caches, hash-gated `expo
   prebuild` and the warm Android emulator pool. The pool has no target of its own. `make qa-android` takes
   emulators from it and boots those that do not run yet, and `make qa-android-down` returns them. They keep
   running for the next command or project. Since 0.51.3 an idle one stops after
   `BAUKIT_QA_ANDROID_POOL_IDLE_TTL_SECONDS` (600). The pool is on unless `CI` is `true`.
   `BAUKIT_QA_ANDROID_WARM_POOL=0` turns it off, and `BAUKIT_QA_ANDROID_POOL_SIZE` (2) sets how many emulators
   it holds. Products with auth also copy `mobile/src/sign-in/qa-bootstrap.ts`,
   `mobile/src/sign-in/qa-bootstrap.test.ts`, `mobile/src/sign-in/client-hook.ts`,
   `mobile/src/sign-in/redirect-hook.ts`, the calls of these two hooks in `mobile/src/auth.ts`,
   `mobile/app/+native-intent.ts` and, with Clerk or WorkOS, `mobile/src/sign-in/local.ts`, `qaSessionBootstrap`
   in `mobile/app.config.ts`, `mobile/scripts/check-production-bundle.mjs`, `mobile/metro.config.js`,
   `mobile/knip.json` and `mobile/.maestro/shared/sign-in*.yaml` (keeping real Keycloak UI login in
   `.maestro/smoke.yaml` while faster flows use QA session bootstrap).
5. Backends: copy `scripts/backend-image-smoke.sh` and `scripts/backend-image-smoke.test.py` for BuildKit cache
   reuse (`BAUKIT_BUILDX_BUILDER`, `BAUKIT_BUILDKIT_CACHE_FROM`, `BAUKIT_BUILDKIT_CACHE_TO`).

## Upgrading 0.50.0 to 0.51.0

[Upgrade a product](../guide/upgrading.md) explains how to bump the pins and how to render the fresh copy that
the steps name. A product on 0.49.3 applies the 0.50.0 steps below first. "Strict" means a product with
`profile = "strict"` in `baukit.toml`.

1. Bump the pins and install the 0.51.0 CLI and skills. The steps below name the files to copy from the fresh
   render.
2. Strict backends: copy `scripts/mutants.py`, `scripts/mutants.test.py` and `docs/quality-gate.md`. The `mutants`
   step skips the unmutated tests and spends its budget on the build and the mutants. A `.mutants/baseline.json`
   that holds only `unfinished_within_seconds` no longer defers the step; nothing needs to delete it.
3. Products with `web/`: copy `web/scripts/playwright-image.sh` and `web/scripts/playwright-image.test.mjs`; strict
   products also `scripts/gate_remote_host.py`, `scripts/gate_remote.test.py` and `docs/gate-remote-hosts.md`. A
   remote step gets its `memory-gib` as `BAUKIT_GATE_MEMORY_BYTES`, and the Playwright container takes it as
   `--memory` and `--memory-swap`. Before, the container ran under the Docker daemon's cgroup, outside the step's
   limit. A Playwright `webServer` command must not call corepack, because the image has none and no network; use
   the form `node node_modules/vite/bin/vite.js ...` of the 0.51.0 template. Since 0.51.1 the template runs
   `node scripts/serve-dist.mjs` instead.
4. Products with `web/`: copy `scripts/preflight.sh` and add `chromium-headless-shell` to the `playwright install`
   line of `.github/workflows/ci.yml`. Preflight now checks the headless shell the tests launch, and
   `preflight.sh --playwright` runs only the browser check. Strict products also copy `scripts/quality-gate.sh` and
   `docs/gate-remote-hosts.md`: the `web-install` step installs the browsers, so `playwright` waits for them, also
   on a remote host, and the `preflight` step no longer does.
5. Web products: copy `web/e2e/tests/qa-back.spec.ts`. Set `"scroll": true` on a row of
   `web/e2e/navigation-back.json` whose screens are all taller than the window. If your shell scrolls itself
   (`overflow: auto` with a fixed height), move scrolling to the window first, because `startScrollHistory` saves
   only the window position and the row fails otherwise.
6. Web products: copy `web/src/navigation-shell.tsx`, `web/src/navigation-shell.test.tsx` and
   `web/src/styles.test.ts`, and prefix each `body:has(.bk-navigation[data-motion='standard'])` selector in
   `web/src/styles.css` with `html[data-navigation-placed] `. A product that renders the navigation elsewhere sets
   the attribute on `document.documentElement` in a layout effect after reading `document.body`'s layout once.
7. Web apps: copy `web/csp/vite-plugin.ts` and `web/csp/vite-plugin.test.ts`. The CSP plugin sets
   `build.modulePreload.resolveDependencies` and keeps only the module preloads in `index.html`; Vite no longer
   preloads the chunks of an `import()`. WebKit from Playwright 1.66 downloaded each of them twice. If your
   `vite.config.ts` sets `resolveDependencies` itself, the plugin's value replaces yours. Copy
   `web/e2e/tests/console-warnings.ts`, or add its WebKit Cross-Origin-Embedder-Policy entry to your allowlist, and
   the test "the app downloads every script once while it starts" from `web/e2e/tests/qa-console.spec.ts`. Drop any
   filter your e2e code has for late or unused route preloads, and run `node csp/check-build.ts dist` after
   `pnpm build`.
8. Mobile and Expo Router apps: a button whose label names its destination, such as "Back to items", calls
   `useGoUp(destination)` from `@baukit/navigation/expo-router` instead of `useGoBack(destination)`. On the web
   `useGoBack` follows browser history, so after a section reopened on its last detail screen the button opened the
   screen the user came from. `useGoUp` pops to the destination when it is below in the stack and replaces the
   current screen with it otherwise. Keep `useGoBack` for a button labelled "Back". Check that each such row of
   `navigation-back.json` expects the named destination. Before 0.51.4 the button does nothing on a screen below
   `Tabs` whose folder has no `Stack` layout. Take 0.51.4 for such screens; a nested `Stack` you added as a
   workaround can stay.
9. Mobile: copy `src/screen-marker.tsx` and `src/screen-marker.test.tsx`. The marker renders again when the open
   screen reports its options, so it names the right route after an Android cold start from a link to a screen
   other than `/`. Products with sign-in also copy `src/app-shell-consent.test.tsx`, which renders `AppShell`
   without a router and mocks the marker.
10. Backends: copy `pull` and `read_items` from `crates/<app>-postgres/src/lib.rs`. The pull calls
   `SyncTrace::pull_failed(owner)` when its items query fails, before the transaction rolls back. A product with
   more tables calls it on the error of each query; otherwise trace validation rejects the pull that retries after
   a failover.
11. Mobile apps: copy `src/navigation-back.test.tsx`, and with sign-in `src/account-deletion-path.test.tsx`.
    Both run on Jest's fake timers, so the 32 ms timer that ends a tab transition no longer fires outside `act`
    on a loaded host.

## Upgrading 0.49.3 to 0.50.0

[Upgrade a product](../guide/upgrading.md) explains how to bump the pins and how to render the fresh copy that
the steps name. A product on 0.49.2 applies the 0.49.3 steps below first. "Strict" means a product with
`profile = "strict"` in `baukit.toml`.

1. Bump the pins and install the 0.50.0 CLI and skills. Backends: copy `scripts/mutants.py`,
   `scripts/mutants_cargo.py`, `scripts/shared_postgres.py`, `scripts/mutants.test.py` and
   `backend/.cargo/mutants.toml`, and add the `[profile.mutants]` table and its two overrides from the fresh
   `backend/.config/nextest.toml`. Strict backends also copy `scripts/quality-gate.sh` and `docs/quality-gate.md`;
   `BAUKIT_MUTANTS_BUDGET` then sets the budget of the `mutants` step in seconds. `mutants.toml` passes
   `--profile=mutants`, so nextest fails every mutant until the profile exists. Install cargo-mutants 27.1.0 as
   before: the script now calls the `cargo-mutants` binary itself. A container your tests start without baukit-test
   needs the labels of `baukit_test::container_labels()`, or at least `dev.baukit.test=true` and
   `dev.baukit.test.manifest-dir` with the crate's `CARGO_MANIFEST_DIR`, or it stays until the step ends. A nextest
   setup script that starts a server for every test run, such as Keycloak, moves to `[quality.mutants_fixtures]` in
   `baukit.toml` for the mutation runs and skips its start when the variables the fixture exports are set.

## Upgrading 0.49.2 to 0.49.3

[Upgrade a product](../guide/upgrading.md) explains how to bump the pins and how to render the fresh copy that
the steps name. A product on 0.49.1 applies the 0.49.2 steps below first. "Strict" means a product with
`profile = "strict"` in `baukit.toml`.

1. Bump the pins and install the 0.49.3 CLI and skills. Strict backends: copy `scripts/mutants.py`,
   `scripts/mutants.test.py` and `docs/quality-gate.md`. The `mutants` step no longer fails after two runs
   without a mutant. A gate in a fresh worktree builds `.mutants/target` from scratch, and when that takes longer
   than `first_run` the step passes, stays out of the result cache and leaves the mutants to `make mutants-diff`
   and the nightly run.
2. Strict products: copy `scripts/gate.test.py`. Its teardown tests no longer fail on a branch that is behind main.

## Upgrading 0.49.1 to 0.49.2

[Upgrade a product](../guide/upgrading.md) explains how to bump the pins and how to render the fresh copy that
the steps name. A product on 0.49.0 applies the 0.49.1 steps below first. "Strict" means a product with
`profile = "strict"` in `baukit.toml`.

1. Bump the pins and install the 0.49.2 CLI and skills. Strict backends: copy `scripts/mutants.py`,
   `scripts/mutants.test.py`, `backend/.cargo/mutants.toml` and `docs/quality-gate.md`. When `first_run` of
   `[quality.mutants_budget_seconds]` cannot hold the unmutated tests, the `mutants` step now passes with `deferred
   to nightly` instead of failing after two runs without a mutant. "Nightly" means a scheduled run of `make
   mutants` or `make mutants-diff`; a product without one tests no mutant at all until it raises `first_run` above
   the time of its suite, build included. A product that set `additional_cargo_test_args` of its own in
   `backend/.cargo/mutants.toml` moves `--workspace` to `additional_cargo_args`.
2. Backends with a dedicated PostgreSQL cluster: copy `deploy/gitops/testing/backing/postgres-dedicated/postgres.yaml`
   and its `production` twin. They pin the PostgreSQL 18.7 trixie rebuild, which fixes CVE-2026-150246.
3. Products with `web/` or `mobile/`: `@baukit/eslint-config` uses typescript-eslint 8.76.0, whose
   `prefer-optional-chain` also flags a null check followed by a property comparison. Write `x?.prop === value`
   where the result is the same, which holds when `value` cannot be `undefined`.
4. Products with `web/`: set `vite` to 8.4.4 in `web/package.json` and run `corepack pnpm install`. It fixes
   GHSA-p4f5-76q4-ffq7, which osv-scanner reports for vite 8.3.6 and older. vite 8.4 can split shared modules into
   more chunks; `node csp/check-build.ts dist` names every script missing from `web/csp/script-inventory.json`, and
   each one needs an entry with its purpose.

## Upgrading 0.49 to 0.49.1

[Upgrade a product](../guide/upgrading.md) explains how to bump the pins and how to render the fresh copy that
the steps name. A product on 0.47 or 0.48 applies the 0.48 and 0.49 steps below first. "Strict" means a product
with `profile = "strict"` in `baukit.toml`.

1. Bump the pins and install the 0.49.1 CLI and skills. Copy every template-owned file that changed, as
   [Copy the template-owned files](../guide/upgrading.md#copy-the-template-owned-files) shows. For a strict
   backend these are `scripts/mutants.py` and `scripts/mutants.test.py`: the `mutants` step runs the unmutated
   tests once, stores their time in `.mutants/baseline.json`, and later calls skip them. A suite that takes
   longer than `first_run` no longer makes the step fail before it tests a mutant. Raise `later` in
   `[quality.mutants_budget_seconds]` until it fits one mutant's run of the whole suite.
2. Copy the template's root `.dockerignore`. It leaves out every path a `.gitignore` of the product ignores, so
   the backend image build no longer sends `.mutants`, the gate output folders or `web/.env` and `mobile/.env`
   into its context and the BuildKit cache. Add a line for each path your own `.gitignore` files add. An image
   that copied git-ignored build output now fails with a `not found` error; build that output in a
   `[backend.image] pre_build` step instead.
3. Products with `web/` or `mobile/`: add `semver@6: 6.3.2` and `semver@7: 7.8.6` to the `overrides` of their
   `pnpm-workspace.yaml` and run `corepack pnpm install`. They fix GHSA-rfgr-cjwv-66j6, which osv-scanner
   reports.
4. On the shared PostgreSQL server of `rust-tests` and `mutants`, `container()` of a `baukit-test` fixture is
   `None`. A test that reaches the container calls `with_own_container()`.

## Upgrading 0.48 to 0.49

[Upgrade a product](../guide/upgrading.md) explains how to bump the pins and how to render the fresh copy that
the steps name. "Strict" means a product with `profile = "strict"` in `baukit.toml`. Step 20 is for platform
operators.

### Pins and generated files

1. Bump the pins and install the 0.49 CLI and skills. Copy every template-owned file that changed, as
   [Copy the template-owned files](../guide/upgrading.md#copy-the-template-owned-files) shows. The
   [template changelog](../../templates/common/CHANGELOG.md) names them.
2. Web: move `@playwright/test` in `web/package.json` and the image in `web/scripts/playwright-image.sh` to 1.66.0
   together, run `corepack pnpm install`, and record your screenshot baselines again, because Chromium and WebKit
   changed. `playwright-image.sh` refuses an image whose version differs from the installed package. The
   Playwright images ship without Python since 1.66.0, so a compose service of your own that runs Python in
   one needs an image that adds `python3`.
3. Remove your override of `typescript-eslint`. `@baukit/eslint-config` brings 8.75.0, and the lock then holds
   one version.
4. Mobile: copy `.github/actionlint.yaml` and run `baukit check template-files --update`. Move a runner label of
   your own into a workflow of your own.

### Backend

5. Replace `HubClient::report_erasure_completed(erasure_id)` with
   `report_erasure(erasure_id, ErasureReport::Completed)`, and report an erasure your product cannot finish with
   `ErasureReport::Failed { error_code }`. The old method posted to `/completion`, which the hub does not have, so
   the hub answered every report with 404 and the erasures stayed pending. Without sign-in, copy
   `HubErasureCompletions` in `backend/crates/<product>-api/src/platform.rs` and the hub mock in
   `backend/tests/platform_integration.rs`. The pending reports go out on the next run.
6. Write `@DATABASE_URL@` for a second database setting in `backend/image-smoke.env`, for example
   `<APP>__APP_DATABASE__URL=@DATABASE_URL@`. The image check fills in the URL of its fresh database. A setting
   of your own that turns on browser sessions or needs a keyring also goes there, for example
   `<APP>__CREDENTIAL_VAULT__KEYRING=1:<32 bytes in base64>`, because the check starts the API without an
   identity provider.
7. With sign-in: list each client scope binding that you added by hand in `keycloak/realm.json` before you copy
   `scripts/reconcile_keycloak.py`. The script now removes a binding that the realm file does not list.
8. Pass `LLVM_PROFILE_FILE` to a command that your own tests start after `env_clear()`, as `configured_command`
   in `backend/tests/config_loader.rs` does. Otherwise a coverage run leaves `default_*.profraw` files in the
   crate folder.
9. Strict: drop the entries for names that end in `KEYRING` from `[placeholders]` in
   `deploy/config-check.toml`. The check gives such a secret a placeholder in the `version:key` form itself.

### Web and mobile

10. Copy `web/e2e/tests/qa-back.spec.ts`. With `@baukit/navigation` 0.49, `startScrollHistory` returns a reload
    at the bottom of a page to that position also when the page grows shorter while it unloads, as Chrome's
    switch of the generic `monospace` font does in the Playwright image.
11. Copy `web/scripts/ui-explore.mjs`. It starts `vite preview` on 127.0.0.1, so it also works where
    `/etc/hosts` lists `::1` for `localhost`, as on GitHub's Ubuntu runners.
12. WorkOS: copy `web/scripts/image-smoke.sh` and drop `BAUKIT_WEB_WORKOS_CLIENT_ID` from
    `scripts/quality-gate.local.sh`.
13. Type a fake of `RevenueCatModule` with `RevenueCatPackage`, `RevenueCatOffering` and `RevenueCatOfferings`
    from `@baukit/purchases-revenuecat`, and drop the deprecated SDK fields it set.
14. Mobile with `BAUKIT_QA_DEVICE_BROKER`: copy `mobile/scripts/qa/android-env.sh` and
    `mobile/scripts/qa/android-broker.sh`. When the broker has no free device, the scripts boot the AVDs in
    `ANDROID_AVD_HOME` instead of failing with exit 3.

### Strict gate

15. Copy `scripts/quality-gate.sh`. `rust-tests` builds its test binaries before it starts PostgreSQL. Drop a
    definition of `use_playwright_report` from `scripts/quality-gate.local.sh`, because every product now has
    one.
16. Copy `scripts/mutants.py`. It links each installed `node_modules` into its copy of the repository, so a Rust
    test that runs node on your TypeScript passes the unmutated baseline.
17. With `[gate.remote]`: copy `scripts/gate_remote.py`, `scripts/gate_remote_host.py`,
    `scripts/gate_remote.test.py` and `docs/gate-remote-hosts.md`, then check each host against that guide.
    Only a rootless Docker daemon of the gate's user, with `cgroup-parent` set to the host's slice, keeps a step's
    containers inside its memory limit. A run now holds a host's slot from its first step there until it ends,
    and pushes the commits of private git dependencies that `Cargo.lock` locks, so the host needs no
    credentials for them.
18. Optional: cap a remote step's workers with `workers = N` in `[gate.remote.STEP]`. An 8 GiB `rust-tests`
    step builds with 5 cargo jobs without it.
19. Optional, web: give a host `playwright-image = true` in `gate-hosts.toml`, never in `[gate.remote.STEP]`,
    where the gate refuses it, when it lacks Playwright's system
    packages, as Arch does. `playwright` and `webkit-repeats` then run in the pinned image without a network.
    Copy `web/scripts/playwright-image.sh`, `web/scripts/screenshots.sh` and `web/e2e/playwright.config.ts`
    with it.

### Platform operators

20. List the PriorityClasses of your own cluster, one per line, under the key `classes` of the ConfigMap
    `kyverno/baukit-priority-classes`, and drop an exception from `require-priorityclass` that only allowed
    them. Kyverno's reports controller gets 256Mi of memory, and its background scan runs every 4 hours.
    `BaukitFalcoEventsDropped` now names the syscall kind and direction that lost the most events.

## Upgrading 0.47 to 0.48

[Upgrade a product](../guide/upgrading.md) explains how to bump the pins and how to render the fresh copy that
the steps name. "Strict" means a product with `profile = "strict"` in `baukit.toml`. Steps 22 to 24 are for
platform operators.

### Pins and generated files

1. Bump the pins and install the 0.48 CLI and skills. Copy every template-owned file that changed, as
   [Copy the template-owned files](../guide/upgrading.md#copy-the-template-owned-files) shows. The
   [template changelog](../../templates/common/CHANGELOG.md) names them. `pnpm install` can also fail because
   your old `pnpm-lock.yaml` names `@baukit/*` versions that are less than a day old. Add each version that pnpm
   names to `minimumReleaseAgeExclude`, and delete those lines after the install.
2. Write `account_deletion_url` in `data-inventory.toml` as a table and run `baukit compliance render`:

   ```toml
   account_deletion_url = { testing = "https://testing.example.com/delete", production = "https://example.com/delete" }
   ```

   `testing` may stay empty. With `[release] live = true`, the production link must be set and differ from the
   testing one.
3. Delete each entry of `[maintenance.unpurged-tables]` that `baukit check maintenance` calls unneeded.
4. Name a process that your chart does not deploy, such as a backup job of the cluster, with
   `callers = ["outside-chart"]` in its `[egress.*]` entry. Then run `make architecture`.

### Backend

5. Handle the new variants `SuiteStoreError::Unavailable`, `DataSubjectError::Unavailable` and
   `ErasureError::SubjectsChanged` in your matches. Map a database outage in your own `SuiteReplaySource` or
   `SuiteIdentitySource` to `SuiteStoreError::Unavailable`. Your own `ErasureStore` implements `lock_subjects` and
   `fence_subject`.
6. Write `.purges(baukit_jobs::FINISHED_JOB_RETENTION)` for `.purges()` of `PostgresJobStore`, or pass your own
   retention and delete the closure that replaced the entry `job_outbox`.
7. Refuse the NUL character once for all routes, because PostgreSQL cannot store it:
   - Add `.layer(baukit_http::refuse_nul())` before `.with_state(state)` in `routes` of the API crate, and to
     each router with product text that you merge outside `routes`. Leave out routes that check a signature.
   - Delete your own layer or `ApiJson` wrapper for it. A handler that reads `axum::Json`, `Bytes` or a form is
     not covered, so switch it to `ApiJson` or keep its check.
   - Add `.layer(axum::Extension(NulInJson::Allowed))` to a route that judges each change of a batch on its own,
     such as a sync push, and keep the check of its handler.
   - Add `.status(When::Always, 400, "The URL holds a NUL character.")` after the other 400 rules in
     `error_response_rules`. The error details name `url` or `body` and no longer a field.
   - Copy `backend/tests/composed/nul_character.rs` and its line in `mod.rs`.
8. Return the other accounts of a person from `ProductErasure::further_subjects` if one erasure removes several.
   The service then locks and fences all of them before your `erase` runs. An erasure that wraps another one
   passes the call on. A transaction of your own, such as an operator command, calls
   `PostgresErasureStore::lock_subjects` once with all subjects and then `fence_subject` for each. Delete your
   copy of the lock formula.
9. Run `scripts/openapi.sh` and `scripts/openapi-client.sh`. The suite routes document the `503`, and
   `session_expired` and `profile_erased` carry a `WWW-Authenticate` header.
10. Products without a worker: add this to `baukit.toml` and run `baukit generate dockerfile`. The image had no
    purge program, so each run of the `maintenance` CronJob failed.

    ```toml
    [backend.image]
    binaries = ["api", "purge", "migrate"]
    runtime_binaries = [{ stage = "api", binary = "purge" }]
    ```
11. Fix what the new rule `rust-sql-limited-lock-in-subquery` of `baukit check patterns` finds. Step 17 of
    [Upgrading 0.46 to 0.47](#upgrading-046-to-047) shows the safe form.

### Web and mobile

12. Check code that relied on `maxRetryAfterMs` to shorten a `Retry-After`. A call whose `Retry-After` is longer
    now fails at once, and the route stays held for the whole time. `maxCooldownMs` caps only the cooldown after
    network failures. Set `maxRetryAfterHoldMs`, one hour by default, if you had lowered it for `Retry-After`.
13. If `baukit doctor` names `createFetchHandler` in your service worker, do step 30 of
    [Upgrading 0.44 to 0.45](#upgrading-044-to-045).
14. Copy `mobile/src/screen-styles.ts` with the screens that import it.
15. Pass `auth.ready` as the second argument of `useSignInReturn` in `mobile/app/_layout.tsx`, and list each
    screen that a reload or a link may open in `LINKABLE_ROUTES` of `mobile/src/routes.ts`. A reload of any other
    signed-in screen ends on the start screen.
16. Products with connected apps can replace their own runtime, storage and page code with `createSuiteRuntime`
    and the hooks of `@baukit/suite-client/react`. Show a "Continue" button that calls `approve` in state
    `redirect` and one that calls `retry` in state `login`, because a person can return to those states with the
    Back button. The [package README](../../typescript/packages/suite-client/README.md) shows the wiring. A
    connection that a person has started while you deploy must be started again.
17. Copy `web/nginx/30-baukit-runtime.sh` and `web/nginx/default.conf` together, and remove a
    `location = /index.html` of your own, because nginx refuses two. To give `og:image` an absolute address, see
    [Runtime values in the page](../guide/frontend.md#runtime-values-in-the-page). If your sign-in popup starts
    on a page of your app, name that page `/sign-in-popup.html`, set `POPUP_SIGN_IN` to `true` and drop your own
    nginx location for it.

### Strict gate

18. Add `<PREFIX>__RATE_LIMIT__REDIS_URL=redis://127.0.0.1:6379/` to `backend/image-smoke.env` if your API needs
    Redis to start. If you changed `test_postgres_image` in `scripts/quality-gate.sh`, name that image at the
    `postgres` service of `compose.yaml` instead.
19. Copy `backend/.config/nextest.toml`. It ends a test after 15 minutes, so give a test of yours that runs
    longer a `slow-timeout` override.
20. Copy `scripts/test-inventory.py`, its test and `mobile/scripts/variant-environment.test.mjs`, and drop your own
    versions.
21. Lint each package with one `eslint . --max-warnings=0` again if you split that run because Node ran out of
    memory, and remove an override of `typescript-eslint`. `@baukit/eslint-config` now brings 8.71.2, which needs
    less memory for zod schemas.

### Deployment

22. Fix what `deploy-values` and `deploy-config` now report. Both fail for an overlay whose HelmRelease installs no
    `baukit-app` chart. Both now follow `spec.chartRef`, so they check values that they skipped before.
    `deploy-values` also fails on a kustomize patch whose
    target matches no resource. Delete such a patch or correct its target.
23. Before you set `canary.enabled` on a running release, follow "Turn the canary on for a running release" in the
    [chart README](../../deploy/chart/baukit-app/README.md#turn-the-canary-on-for-a-running-release). The API
    answers 404 for a while otherwise. A Secret that only one process needs can move to `existingSecretRefs` of
    that process.

### Platform operators

24. Write `job="apiserver"` in your own queries on `aggregator_*`, `apiextensions_*`, `apiserver_*`, `etcd_*`,
    `scheduler_*`, `watch_cache_*` and `workqueue_*` that name `job="kubelet"`.
25. Restart Prometheus once after the upgrade, because a reload does not lower its memory:
    `kubectl -n observability delete pod -l app.kubernetes.io/name=prometheus`.
26. Expect `BaukitFalcoEventsDropped` when a Falco pod lost more than 0.1 percent of its events within 10 minutes,
    no longer after one lost event.

## Upgrading 0.46 to 0.47

[Upgrade a product](../guide/upgrading.md) explains how to bump the pins and how to render the fresh copy that
the steps name. "Strict" means a product with `profile = "strict"` in `baukit.toml`. Steps 24 to 26 are for
platform operators.

### Pins and generated files

1. Bump the pins and install the 0.47 CLI and skills. Copy every template-owned file that changed, as
   [Copy the template-owned files](../guide/upgrading.md#copy-the-template-owned-files) shows. The
   [template changelog](../../templates/common/CHANGELOG.md) names them. Copy `scripts/gate_remote.py`, `scripts/gate_remote_host.py` and
   `scripts/gate_remote.test.py` together. With sign-in, also take `backend/image-smoke.env` from the fresh
   copy, or add its lines to yours, and delete the settings your API does not have.
2. Leave a first migration as it is in a database that has applied it. The template's copy has a new comment, and
   sqlx refuses a changed checksum.
3. Run `make architecture`, because some sentences of `docs/architecture.md` changed and
   `baukit check architecture` compares the text.
4. Set `account_deletion_url` to your public page before you set `[release] live = true`. `baukit check
   data-inventory` refuses `example.com`, other reserved names, `localhost` and IP addresses.
5. Replace the label `BAUKIT MOBILE` on each screen that `baukit doctor` names. Commit no root key for a test
   stack, because `secret-scan` fails on it. See
   [managed-data-keys.md](managed-data-keys.md#settings).

### Backend

6. Copy the suite migration `013_suite_link_withheld.sql` and apply it before the new store code. See
   [withheld-suite-links.md](withheld-suite-links.md).
7. Take client timestamps as `ClientTimestamp` in a product that merges with `baukit_sync::hlc`. See
   [client-timestamps.md](client-timestamps.md).
8. Only if you call `horizon::check_pass_cursor`, `check_pull_cursor` or `page_pass_horizon` of `baukit-sync`
   yourself with a `(revision, id)` cursor: move to `check_pass_position(cursor.position(), ..)` and
   `page_pass_horizon_at`. The old functions see only the revision and miss a purge inside it.
   `open_pull_window` does this for you. A server in TypeScript passes the position to `checkPassCursor` and
   `pagePassHorizon` of `@baukit/sync-client`.
9. Set `with_audiences` if your Clerk or WorkOS token template writes `aud`, and rename a custom `client_id`
   claim in a Clerk template. If a Keycloak realm stands in for Clerk or WorkOS, take `aud` out of its tokens
   before you deploy, or every signed-in request gets a 401. Verify OAuth access tokens with
   `ClerkOAuthVerifier` or `ClerkMcpVerifier`. See [session-token-audience.md](session-token-audience.md).
10. Check the pool of a backend with browser sessions. At most half of `max_connections` refresh at the same time
    in each process, and one that waits longer than a second answers `503` and keeps the session. Set another
    limit with `BrowserSessionConfig::with_max_concurrent_refreshes`.
11. Add `.service_wide()` to the `ApiError::unavailable` of your database error, and copy the check in
    `postgres_outage.rs`. A `503` without it holds back only the route that answered, so a database outage would
    no longer open the outage banner. Do not add it to a `503` of one feature. Baukit sends
    `x-baukit-unavailable-scope: service` on the `503` of a failed identity verification, of a server without a
    free concurrency permit, of a rate limit store that fails closed in `layers`, and since 0.47.1 of the erased
    profile check in a database outage. `@baukit/api-runtime` holds back every route of the origin until
    `Retry-After` for a `503` with the header, and only the route that answered for one without it. With sign-in, go to 0.47.1:
    the check for an erased profile in 0.47.0 answers `500` in a database outage. See
    [who returns 503](../platform/resilience-contract.md#who-returns-503).
12. Run the OpenAPI drift test. It fails on a path parameter that its path does not contain. utoipa documents
    the fields of an `IntoParams` struct that way when the handler takes them through `ApiQuery`. Add
    `#[into_params(parameter_in = Query)]` to the struct, then run `scripts/openapi.sh` and
    `scripts/openapi-client.sh`. `quality.openapi_compatibility` can report the corrected parameters as breaks.
13. Check text limits with `check_sent_text` where the schema has a `maxLength`. A name whose padding makes it
    too long now gets `400`.
14. Stop registering a recurring job whose handler ends its chain by not storing the next slot. The runner now
    stores a missing slot itself.
15. Products without a worker copy `purge.rs`, and with sign-in also `backend/tests/purge_process.rs`, its line
    in `backend/tests/main.rs` and the `pub` items of `backend/tests/config_loader.rs`. The binary now fails on a
    broken audit chain.
16. Adapt your own implementations and literals:
    - `AuditLog` implements `retain_batch` instead of `apply_retention`, and `RetentionOutcome` has `more`.
    - `PurgeBatch` and `PurgedTable` have `findings`.
    - `DeviceRegistry` implements `unregister_installation`.
    - The closure of `check_credential_probe_conformance` and `assert_credential_probe_conformance` takes the
      request timeout as its second argument. Build the adapter with it.
17. Move every limited `SELECT ... LIMIT ... FOR UPDATE` that stands directly inside `IN (...)` of an `UPDATE`
    or `DELETE` into a `WITH batch AS MATERIALIZED (...)` part and write `IN (SELECT id FROM batch)`. PostgreSQL
    may otherwise run it once per row and change more rows than the limit. Test a batch statement over
    `baukit_test::nested_loop_connect_options`.

### Web and mobile

18. Copy `src/api-availability.ts` and its test, and with sign-in `src/delete-profile-cooldown.test.ts`. The
    outage banner otherwise opens for one held route.
19. Name the `EXPO_PUBLIC_*` variables that a mobile build reads in `VARIANT_PUBLIC_INPUTS` of
    `mobile/src/product.ts`, and copy the changes of `app.config.ts`, `metro.config.js` and `scripts/csp.mjs`. A
    build with `APP_VARIANT` ignores `.env` files and every other such variable. Set `APP_VARIANT` in the shell,
    not in an `.env` file.
20. With push: mount `push_sign_off_router` outside the limiter of the signed-in API, and call
    `PushRegistration.signOff(api)` from `subscribeSessionExpired` and at each start that finds no session. Your
    `api.unregister` must reject when its request fails. See
    [push and notifications](../guide/push-and-notifications.md).
21. With a local database: pass `countUnsentChanges` to `ScopedPersistenceLifecycle`, from
    `dexiePartitionStorage` or `expoSqlitePartitionStorage`, and call `purgeSignedOutPartitions` with an age you
    choose. Your `erase` hook must succeed when the data is already gone. `deleteExpoSqliteDatabase` does.
22. Add `erase(storeName)` and `remaining(storeName)` to the adapter you pass to
    `describeScopedPersistenceContract`.
23. Do not go back to 0.46 on a device that ran 0.47 with `SecureStoreScopedPersistenceRegistryStore`. The older
    app cannot read the new registry items and blocks local data.

### Platform

24. Let a kube-state-metrics of your own export `cronjobs`, and scrape it with `honorLabels: true`. An overlay
    that replaces `customResourceState` or `rbac.extraRules` adds the `Database` entry and the resource
    `databases`. Otherwise the new maintenance and restore alerts never fire.
25. Plan free storage for one more volume of the size of `postgres-cluster`. The restore test now runs every month
    in the hetzner and baremetal overlays too. On node disks it also wants 15 percent of the disk free in the
    baremetal overlay. Set `spec.suspend: true` to keep it off.
26. Set `RESTORE_VOLUME_ON_NODE_DISK` to `"false"` in an overlay whose StorageClass does not keep its volumes on
    the node.

## Upgrading 0.45 to 0.46

Do the steps in this order. [Upgrade a product](../guide/upgrading.md) explains how to bump the pins and how to
render the fresh copy that the steps name. "Strict" means a product with `profile = "strict"` in `baukit.toml`.
Steps 37 to 40 are for platform operators.

Finish step 31 in every tenant before the operator applies the policy of step 38. Nothing else ties a product
to the platform of the same release, so either can go first.
[Roll out the upgrade](../guide/upgrading.md#roll-out-the-upgrade) has the order on the cluster.

### Pins and generated files

1. Install the 0.46 CLI and run `baukit generate release-age-excludes`. It prints the excludes of its own
   release, also before your pins change, and refuses pins newer than itself. Then bump the pins.
2. Move to Rust 1.100.1. Set it in `mise.toml` and run `mise install`. Steps 3 and 4 update the workflows and
   the image. The other parts of [rust-builds.md](rust-builds.md) are step 33.
3. Delete links to and hand-made copies of `baukit-*` and `qa` skills, because the template now owns the skills.
   Then copy every template-owned file that changed, as
   [Copy the template-owned files](../guide/upgrading.md#copy-the-template-owned-files) shows. Steps below do
   not list these files again. [product-skills-and-docs-check.md](product-skills-and-docs-check.md) covers the
   skills and the stricter `docs` and `agent-docs` rules of `baukit check`.
4. Run `baukit generate dockerfile`. Every image that runs now carries the label `dev.baukit.version`. Remove
   `images` from the `[quality.affected]` entries of `baukit.toml` and read
   [release-check-and-image-start.md](release-check-and-image-start.md). Step 32 depends on it.

### Backend

5. Declare which binaries need PostgreSQL and Redis. Outside local the process stops when an address is missing
   or points at this host, and it warns about keys that nothing reads. `ServiceInfo::log_startup` takes the
   whole `BaukitConfig`. The strict gate checks every overlay in the new step `deploy-config`. See
   [startup-configuration-checks.md](startup-configuration-checks.md), also for Redis in the overlays and the
   issuer of Clerk and WorkOS.
6. Pass the wait to `ApiError::rate_limited`, which sends it as `Retry-After`. See
   [rate-limited-retry-after.md](rate-limited-retry-after.md).
7. Give an open circuit breaker its own arm. `baukit check patterns` fails on a `_` arm that hides it. See
   [egress-error-arms.md](egress-error-arms.md).
8. Products that deliver suite events handle `DeliveryAction::Withheld` and implement
   `SuiteDeliveryRunner::withhold`. See [withheld-suite-events.md](withheld-suite-events.md).
9. Add `0006_erasure_job_trigger.sql` of `baukit-erasure` as the next migration of the product. It creates the
   trigger `erasure_job_failed` again where a product dropped it, and changes nothing where the trigger exists.
10. Replace your purge jobs with the one maintenance run, and delete queued `audit.maintenance` jobs. The
    `platform-purge` binary is now `purge`, and a product without a worker enables `maintenance` in the chart.
    `baukit check` fails for an expiring table without a purge. See
    [maintenance-purges.md](maintenance-purges.md). Before you purge tombstones of synced tables, pull through
    `open_pull_window` and make every client rebuild on a 409 `resync_required`. See
    [sync-pull-window.md](sync-pull-window.md#answer-resync_required).
    If you run `verify-observability.sh`, its known gaps need `maintenance_deleted_rows_total` and
    `maintenance_purges_total` when it runs before the first purge.
11. `baukit check security` requires a call of `assert_subject_erased` in a product with sign-in and a
    `data-inventory.toml`. Copy `backend/tests/subject_erasure.rs`, add it to the tests of the `-bin` crate and
    seed your own tables. See [security-check-rules.md](security-check-rules.md#add-the-access-probes).
12. `replay::ReplaySetup::clock` is a `ReplayClock`. Build the captured app with `CapturedClock(SystemClock)`,
    and a replay answers with the recorded timestamps. Code that names the old type `SimClock` changes,
    and code that builds a `CassetteHeader` adds the field `clock`.
    Cassettes recorded before still load and keep their old limit. See [record and replay](../guide/replay.md).
13. Copy `assert_finalized` from `backend/tests/composed/support.rs` and its call in `layer_coverage.rs`. The
    test fails on a route that the composition root merges after `finalize`, because such a route has no request
    id, no security headers and no HTTP metrics. Move the merge in front of `finalize`.

### Web and mobile

14. `SilentTokenBroker`, `SilentTokenError` and `completeSilentTokenCallback` are gone from `@baukit/auth-web`.
    Use `BrowserSessionClient`, and delete the callback page of the broker.
15. Handle the new reason `account_changed` of `BrowserSessionClient`, which ends the old account's session in a
    tab when another tab signs in as another account. Add it to each `switch` over `SessionExpiredReason`, and
    pass it to `useSessionPersistence`. Without a change, the app treats it as a sign-out and a reload shows the
    new account. To switch at once, take `useSessionEvents`, `endSession` and `clearReason` from
    `web/src/auth-session.ts` of the auth template.
16. Pass `labRealm` to `buildVariantFrom`. It is the realm the product's lab API trusts. Add `LAB_REALM` to
    `mobile/src/product.ts` and pass it in `mobile/app.config.ts`. A product that shares a realm with others
    names that realm. Without `labRealm` and without `EXPO_PUBLIC_LAB_OIDC_ISSUER`, a lab or dev build fails.
17. In a mobile app with sign-in whose web build has no separate web app, a login now returns to the page in
    `returnTo`. Take `sign-in-return.ts`, `sign-in/port.ts`, `sign-in/browser-client.ts`, `auth.ts`,
    `auth-feedback.ts` and `web-sign-in-return.test.tsx` from `mobile/src` of the auth template, and the
    `rememberSignInReturn` call from `mobile/app/(auth)/sign-in.tsx`. `signIn()` resolves with
    `{ status: 'redirecting' }` when the page leaves for the provider. It was `cancelled`. The route waits in
    `sessionStorage`, so add its key `<product>.return-route` to your own list of browser storage keys if you
    keep one.
18. Search for every `signOut()` on a `PurchaseFlow` of `@baukit/purchases-core`, also inside an account switch.
    It now rejects with the code `timeout` when the store does not answer within 30 seconds, so code after an
    `await` never runs and the next account gets no plan. Do not wait for it. The state of the flow changes at
    once, and the flow runs the store calls in order by itself:

    ```ts
    void ignoreFailure(flow.signOut(), 'the next sign-in replaces the store user');
    await flow.identify(nextSubject);
    ```

    If your app switches to another purchase port at sign-out, such as one for guests, keep the old port until its
    `reset()` has run. The flow calls it after `signOut()` returns, so a port that you replace in the same tick
    leaves the old account in the store SDK.

    `ignoreFailure` comes from `@baukit/async`. `identify()` rejects with `timeout` too. Do not call it again,
    because the flow goes on when the store answers. Add `timeout` to each `switch` over `PurchaseErrorCode`.
19. Adopt the settings page with a color mode and two accent colors. The web app follows the dark mode of the
    system, the mobile preference `theme` is now `mode`, and sign out is the last entry of the profile menu. See
    [settings-contract.md](settings-contract.md). Code or a test that builds an `AccountConsentSnapshot` of
    `@baukit/api-runtime` itself adds the new field `loading`, `false` once the choice is known.
20. Back in the browser stays in the app, tabs keep their history, and three lint rules check it.
    `browserNavigation()` takes a window with `navigation` instead of `history.length`. See
    [back-navigation.md](back-navigation.md). The mobile part needs `expo-router` 57.0.31 or a later 57.0 patch.
21. Run the conformance suite of `@baukit/sync-client`. It has two new cases that a product's adapter can fail.
    See [sync-conformance-cases.md](sync-conformance-cases.md).
22. Fix the findings of `baukit/no-text-instant-order`. It fails on `<`, `>` and `localeCompare` between two
    timestamp texts, unless both are fields of one record or the file that declares the field fills it with
    `toISOString()`. Use `compareInstants` from `@baukit/localization-core`. It throws `RangeError` for a text
    that is not a timestamp, so check untrusted text before the call.
23. In mobile apps, fix the findings of `baukit/no-missing-hermes-api`, a call to an API that Hermes lacks, and
    of `baukit/secure-store-key`, a key that SecureStore rejects. Each one throws on a device and passes in
    Jest. Replace `signal.throwIfAborted()` with a check of `signal.aborted`, and `rows.toSorted()` with
    `[...rows].sort()`. For `Intl.PluralRules` and `Intl.RelativeTimeFormat`, load a polyfill or fall back where
    the class is missing. The [eslint-config README](../../typescript/packages/eslint-config/README.md) lists
    what the rules accept.
24. Remove overrides of `navigator.onLine` from the Playwright specs. Browsers behind
    `scripts/with-loopback-network.sh` count as online, and a page that polls only while online now sends those
    requests, so stub them. The script exits 69 on a kernel without the veth interface type. Strict products
    also copy `qa-api-failure.spec.ts`, `qa-signed-out.spec.ts` and `qa-sign-in.spec.ts` from `web/e2e/tests`,
    which lost the tag `@logic`.
25. `web/scripts/image-smoke.sh` takes the app directory, the Dockerfile and the nginx directory. Adapt your own
    calls. It also checks the image of an Expo web build:
    `sh web/scripts/image-smoke.sh mobile mobile/Dockerfile.web web/nginx`.
26. With Keycloak, copy `theme-preferences.js` of the theme `baukit-accessible`, which keeps text on a brand
    color at 4.5:1 or more. The theme check reads the redirect address and the required registration fields from
    the realm. It also needs the child theme `keycloak/themes/baukit-accessible-test`, so copy that directory if
    your product has none.

The emulator start now opens the keyboard once and reads `adb shell dumpsys input_method`. If your tests use a
fake `adb` of your own, let it answer that call with `mIsInputViewShown=true`. Otherwise the start fails with
"the keyboard did not open".

### Strict gate

27. List the steps that are empty on purpose under `[quality.allow_empty]`, and report a count from your own
    steps. A step that checked nothing fails. See [gate-step-counts.md](gate-step-counts.md).
28. Run the new step `test-inventory`, which fails on a test file that no step runs. See
    [test-inventory.md](test-inventory.md). Let browser steps in `scripts/quality-gate.local.sh` take
    `E2E_WORKERS` from the gate, which caps it at 8. See
    [release-check-and-image-start.md](release-check-and-image-start.md).
29. The new step `model-traces` checks traces of the code against the models. A product with a trace spec under
    `models/` declares its paired tests in `models/verify.toml`. See
    [model-traces-step.md](model-traces-step.md).

### Deployment

30. Add a backup for each database, volume and bucket, or say in an annotation why the data needs none. Without
    either, `baukit policy check` fails. See [backup-check.md](backup-check.md). Label the pod template of a
    build or browser workload that fills its memory limit on purpose with `baukit.dev/memory-alerts: "off"`.
31. A tenant `Certificate` may name only hosts of your product Gateway and Services of your namespace. List
    yours with `kubectl get certificates -n <namespace>` and compare `dnsNames` with the listeners of Gateway
    `traefik/<namespace>`. Ask the platform operator for a listener when a host is missing. cert-manager also
    creates a `Certificate` for an annotated Ingress, and the same rule applies.
32. Release to testing once before you promote. The release checks its pinned images in the registry, and a
    promotion of images from before step 4 fails.

### Optional

33. Run cargo with the pinned version in every shell, build smaller tests, link one integration test program per
    crate, and use a compiler cache in the strict gate. See [rust-builds.md](rust-builds.md).
34. In a mobile app with sign-in, bind profile deletion, sign-out, store, push and analytics to the account they
    belong to. See [account-session.md](account-session.md).
35. Set `docs_policy = "enforce"` under `[quality]` once `baukit check docs` passes. The gate then runs the rule.
36. In a strict product, gate steps can run on another host over SSH while this one is busy. See
    [gate-remote-steps.md](gate-remote-steps.md).

### Platform operators

Make the changes of steps 37 to 40 in your overlay before you move the platform to 0.46, or in the same commit.

37. Read the upgrade notes under the release in the
    [platform changelog](../../deploy/platform/CHANGELOG.md). They cover overlays that replace
    `kube-state-metrics.customResourceState` or `rbac.extraRules`, PostgreSQL volumes below 10Gi, your own Deny
    policies, and the k3s files.
38. Compare the `dnsNames` of the tenant Certificates with the listeners of the product Gateways before you apply
    the policy `restrict-tenant-certificate-names`. One that does not match keeps its Secret but cannot change
    any more.
39. Copy `network-policy.yaml`, the patch that deletes the NetworkPolicies of `flux bootstrap` and the two
    `--concurrent` patches of `deploy/platform/components/flux-lockdown` into `flux-system/` of your GitOps
    repository. Before you apply the policies, add one of your own for each Git server, registry or bucket on a
    private address or a port other than 22 and 443, and for a Flux Receiver you expose. Otherwise Flux stops
    fetching from it. "Flux network policies" in `deploy/platform/README.md` has the details.
40. Give the receiver of the `Watchdog` alert a name that ends in `heartbeat`, and send it at least every minute.
    `BaukitAlertmanagerNotDelivering` reads the metrics of those receivers, also of one from an
    `AlertmanagerConfig`, which the operator names `<namespace>/<config>/<receiver>`. Silences and dashboards
    that match `BaukitCnpgBackupStale` get the new label `cluster`.

## Upgrading 0.44 to 0.45

1. Code that matches on `StartupError::BudgetExhausted { first, .. }` gets `Option<Box<E>>` instead of
   `Option<E>`. See [startup-budget-and-postgres-timeouts.md](startup-budget-and-postgres-timeouts.md).
2. The `baukit-app` chart mounts secrets as files by default, and admin tokens and platform receiver
   secrets are `LiveSecret`, which reloads without a restart. Set `config.secretDelivery: env` where an
   image cannot read files, and change the code that passes these secrets. See
   [secrets-reload.md](secrets-reload.md).
3. Replace the client secret settings of the browser session, Keycloak deletion, MCP introspection and
   the hub client with a client authentication method. See [oauth-client-auth.md](oauth-client-auth.md).
   Delete every blank secret from `.env`, `.env.example`, compose files and Secrets, such as
   `<PREFIX>__PLATFORM_CLIENT__TOKEN=""`. A blank one now stops each process at startup.
4. Add `callers` to every `[egress.*]` entry of `data-inventory.toml`, with the processes that make the
   call: `api`, `worker` or `migration-job`. The template's `oidc`, `idp`, `keycloak-admin`,
   `mcp-introspection` and `hub` entries take `callers = ["api"]`. Until an entry has it,
   `docs/architecture.md` lists a gap and shows no edge for the call. Bump the CLI first, because an
   older one rejects the key. Then run `make architecture` and commit the file. The protocols table can
   lose rows: `JobLease` without sign-in and worker, `MembershipCache` without sign-in, and `SuiteLink`
   without an `[egress.suite-peer]` entry.
5. `RateLimitConfig::redis_url` is a `LiveSecret`. Read it with `redis_url.current().expose()`, and build
   it in tests with `LiveSecret::fixed(Secret::new(url))`. A blank value stops the process at startup,
   also with both rate-limit scopes disabled, so remove the setting instead. Replace
   `RateLimitOptions::redis_url()` with `redis_connection_settings()`. Struct literals that do not end in
   `..` add `redis_credentials: RedisCredentials::Url`. The store needs Redis 6 or later.
6. `DatabaseConfig::url` and `listen_url` are `LiveSecret`. Read them with `url.current().expose()`, and
   build them in tests with `LiveSecret::fixed(Secret::new(url))`. Configuration files and variables do
   not change. Struct literals that do not end in `..` add `credentials: DatabaseCredentials::Url`.
7. `baukit check patterns` fails on a `SELECT` or `DELETE` by `WHERE id = $1` alone in a function that
   takes no owner. Add the owner to the function and the query. List a table without an owner under
   `[patterns.global-tables]` in `baukit-check.toml` with the reason, after the CLI bump, because an older
   CLI rejects the key. See [tables without an owner](../guide/security.md#tables-without-an-owner).
8. `baukit check patterns` fails on a function that reads the `email` claim and never reads
   `email_verified`. See [the email claim](../guide/security.md#the-email-claim).
9. `baukit/secure-store-accessible` fails on a `SecureStore` write without `keychainAccessible`. Pass
   `{ keychainAccessible: SecureStore.WHEN_UNLOCKED_THIS_DEVICE_ONLY }`, and wrap `setItemAsync` where
   code gets the whole module, as in the template's `local-data.ts`. `@baukit/auth-native` now sets that
   value unless `secureStoreOptions` names another. A write over an existing iOS item keeps the old
   value, so delete the item first if installed apps must change.
10. In mobile apps `baukit/no-utc-day` also fails on `new Date().toISOString().slice(0, 10)`. Use
    `civilToday` from `@baukit/localization-core`.
11. The `webApp` preset of `@baukit/eslint-config` reports internal links that reload the page, and the
    web template has new browser specs and screenshots. See [web-browser-checks.md](web-browser-checks.md).
12. Move browser sessions, suite link secrets, stored credentials and the hashes of erased subjects to
    managed data keys. Let open erasures finish, add the migrations, create the Secret with the root
    key and recreate development databases. See
    [managed-data-keys.md](managed-data-keys.md).
13. A refused account deletion credential no longer makes ready API pods unready. Copy
    `identity_readiness.rs` from the auth template with its test, delete the old
    `register_identity_provider_readiness` from `src/lib.rs`, and pass the supervisor, the shutdown token
    and the interval in `bin/api.rs`. Move an alert or a check on `identity_provider` to
    `readiness_check_status{check="identity_provider_probe"}`, because `identity_provider` stays green
    after its first success. Code that expects `deletion_status_outcome(401, _)` to be permanent changes
    to `IdentityDeletionError::Retryable`. Raise `max_attempts` from 12 to 100 in `identity_erasure`, so a
    deletion outlasts a rotation: 12 attempts end after about 9 minutes, 100 after about 3.8 hours.
14. Optional: copy the permission table of the auth template. Take `backend/tests/support/permissions.rs`
    and the changed test `item_routes_deny_other_tenants_and_invalid_tokens` of
    `backend/tests/conformance.rs`. With `--platform`, also take `tests/support/organization_hub.rs` and
    the shorter `organization_membership.rs`. Then add a row per operation of yours. Until each
    operation has a row, the test fails and names the missing ones.
15. A product setting whose name starts with `allow_` stops the process when it is true in testing,
    staging or production. Search the configuration of these environments for `ALLOW_` before you deploy. Turn the
    setting off, or register it in `config_loader` with
    `.allow_outside_local("auth.allow_missing_azp", "<reason>")`. A product with a mobile app needs this
    line for `auth.allow_missing_azp` if the setting is true there.
16. Register the lists `consent.purposes`, `consent.exempt_purposes` and
    `consent.global_privacy_control_purposes` with `environment_collection` in `config_loader`, and
    `mcp.required_scopes` with MCP. Until then their variables fail the load.
17. Optional: copy the tests `effective_configuration` and
    `every_setting_loads_from_its_environment_variable` from `backend/tests/config_loader.rs`. Add
    `baukit-config` with the `test-support` feature and `insta` to the dev-dependencies of the `-bin`
    crate. Create the two snapshots once with `INSTA_UPDATE=always`, read them and commit them. From then on, a
    bump that changes a default fails the test until you accept the diff.
18. Run `baukit check security`. It now requires the calls of `assert_cross_tenant_denied` and
    `assert_auth_negative_suite` in a product with sign-in. It also rejects secrets in the environment,
    `subPath` on a Secret, wide or long-lived ServiceAccount tokens, database URLs without
    `sslmode=verify-full`, and image builds that miss a `.cargo/config.toml`. See
    [security-check-rules.md](security-check-rules.md).
19. Text with a NUL character is invalid input. Copy `limits.rs` from the domain crate of the backend
    template, because its `check_text` and `check_json_document` return the new `LimitError::NulCharacter`,
    and check each text field that a client can send with one of them. PostgreSQL cannot store the
    character, so an unchecked field answers 503. Code that matches on
    `baukit_data_subject::ValidationError` or `baukit_integrations::oauth_state::OAuthStateError` without a
    wildcard adds `IdentifierNul` or `InvalidInput`. `baukit-events` and `@baukit/events` reject the
    character in `eventId` and `userId`.
20. The OpenAPI document of the template states the limits that the handlers enforce. Copy the schema
    functions and the test that the product changelog names, then run `scripts/openapi.sh` and
    `scripts/openapi-client.sh`. `quality.openapi_compatibility` can report the narrower request schemas
    as breaks, although the API rejected such requests before. Accept them in
    `docs/openapi-accepted-breaks.json`.
21. The `mutants` step of the strict gate no longer passes without testing anything when no nightly
    timing exists. The first run tests mutants for up to 300 seconds, fails on a survivor in a
    `kernels/` directory or a file with a Kani proof, and can fail a branch that did not touch that
    file. Run `make mutants` before the upgrade and add the missing tests.
    Add `[quality.mutants_budget_seconds]` to `baukit.toml` to change the budgets. Its build directory
    `.mutants/` takes a few gigabytes.
    The step now runs every test of the workspace against a mutant, the ignored ones included. So
    does `make mutants` in standard products, and both need Docker. Copy
    `additional_cargo_test_args` in `backend/.cargo/mutants.toml` and `scripts/shared_postgres.py`
    with `scripts/mutants.py`.
22. A full run of the strict gate exits 2 when `HEAD` does not contain `main` of `origin`. Run
    `git merge origin/main` before it. `--affected`, `--only` and `--step` only warn.
23. With `canary.traffic.enabled`, request `canary.traffic.path` on the API without a login before you
    upgrade the chart. It must answer 2xx. Flagger now rolls the release back when one of the
    first requests gets another status, a 404 and a 429 included.
24. `CredentialVault::load` takes the owner before the scope, like `store` and `delete`. Pass the owner at
    every call, add it to the WHERE clause of your own adapter, and return `NotFound` for a scope of
    another owner. Jobs that load credentials need the owner in their payload. See
    [pass the owner](managed-data-keys.md#pass-the-owner-to-credentialvaultload).
    `PostgresCredentialVault` also seals each credential for its owner, so an UPDATE of `owner_id` makes the
    row unreadable. See [seal credentials for their owner](managed-data-keys.md#seal-credentials-for-their-owner).
25. In a web product, set up `make ui-explore` with the upgrade, because the new files in `web/e2e/explore/`
    need a dev dependency and a `spec.ts`. With sign-in, also copy the two fixes for a sign-in
    that cannot start and for the detail link of a signed-out visitor. See [ui-explore.md](ui-explore.md).
26. Platform operators: look for Kyverno policies that a tenant created. From 0.26.0 to 0.44.0 every
    tenant could write them in its namespace. One that exists stays active after the upgrade, and the
    tenant can no longer delete it. Once the upgraded `kyverno` release is ready, list them:

    ```sh
    for kind in namespacedmutatingpolicies.policies namespacedgeneratingpolicies.policies \
      namespaceddeletingpolicies.policies namespacedvalidatingpolicies.policies \
      namespacedimagevalidatingpolicies.policies policies cleanuppolicies; do
      kubectl get "$kind.kyverno.io" --all-namespaces
    done
    ```

    The platform ships none of these kinds. Read each policy and delete what you did not create yourself.
    Then reconcile the objects that platform Flux applies in that namespace.
27. On a shared cluster, the chart gives a worker with `backing.postgres.shared.directUrlSecretRef` a pool of 5
    connections. A product that sets its own pool keeps it. Set `WORKER__CONCURRENCY` to at most 4, or the
    runner can lose its leases. `postgres-cluster` restarts once for `max_connections: 175`, so update it
    before the app. 175 covers five tenant databases at 30 connections each, plus 25 for everything else.
    Set it higher in your overlay when the cluster has more: twelve databases need 385. Then run
    `deploy/platform/lint/connection_budget.py` on the rendered release, with the live one as `--from-app`.
    See "Connection budget" in `deploy/platform/postgres-cluster/README.md`.
28. Delete the finished bootstrap Jobs that CNPG 1.30 left in tenant namespaces, once the 1.31 operator
    runs. The exception that covered them is gone, so each one violates two Deny policies and raises
    `BaukitKyvernoEnforcedPolicyViolations`. List them, check that each is complete, then delete it by
    name:

    ```sh
    kubectl get jobs --all-namespaces -l 'cnpg.io/jobRole,cnpg.io/jobRole!=major-upgrade'
    kubectl -n <namespace> delete job <cluster>-1-initdb
    ```

29. If you run `verify-observability.sh`, update your file of known gaps. Add the `credential_*_timestamp_seconds`
    metrics when no client uses a key or certificate with a lifetime, the `data_key_*` metrics without managed
    data keys, and the `secret_reload*` metrics in a product that does not call `reload_secrets`. A failed run
    prints the names it found.
    Name the `loop` label in every test and alert that reads `background_loop_last_success_timestamp_seconds`.
    The loops `secret_reload` and `database_credentials` now write it too.
30. Replace `createFetchHandler` of `@baukit/pwa-web` in `web/public/sw.js` or `src/sw.ts` with
    `createFetchListener({...})`, which takes the same options. Register it with
    `self.addEventListener('fetch', fetchListener)` in place of
    `event.respondWith(handleFetch(event.request))`. Run `build:sw` to build the worker copy again.

## Upgrading 0.34 to 0.44

1. Add `baukit-jobs` `0009_baukit_jobs_trace_context.sql` after `0008` and apply it before deploying
   the new binary. It adds the nullable `job_outbox.trace_context` column, so it is expand-only and an
   older binary keeps running against it. The auth and worker templates ship it as
   `0016_baukit_jobs_trace_context.sql`.
2. Add `baukit-jobs` `0010_baukit_jobs_trace_seq.sql` after `0009`. It only creates the
   `baukit_trace_seq` sequence; binaries without the `trace-validation` feature never read it. The auth
   and worker templates ship it as `0017_baukit_jobs_trace_seq.sql`.
3. Add `trace_context: None` to `baukit_jobs::Job` struct literals and `traceparent: None` to
   `baukit_events::EventEnvelope` struct literals that do not end in `..`. `NewJob::new` fills the new
   `NewJob::trace_context` field, so code that builds jobs through it does not change.
4. Implementors of `baukit_trace::TraceSink` add `emit_with_seq` and `send_clock`.
5. Products with a backend add recovery objectives to `baukit.toml`, or `baukit check continuity`
   fails. Start from the defaults `[continuity]` with `rto = "4h"` and `rpo = "15m"`, set the values
   the business agrees to, and copy `docs/runbooks/disaster-recovery.md` from a product that
   `baukit new` renders with the same name.
6. Move clock and jitter implementations to the `baukit-core` `Clock` and `Rng` ports and pick up
   `SecretRng` in the suite and OAuth state services. See [clock-and-rng-ports.md](clock-and-rng-ports.md).
7. Add `baukit-erasure` `0004_erasure_operation_requeue.sql` after `0003` and apply it before deploying the
   new binary, then change `ProductErasure::erase` to take `&mut PgUnitOfWork`. The auth template ships the
   migration as `0020_identity_erasure_operation_requeue.sql`. Look for failed erasure operations first. See
   [erasure-store-port.md](erasure-store-port.md).
8. If you run `verify-observability.sh` or `check-observability-metrics.py`, update your file of known gaps. It
   must list exactly the charted metrics that your product does not export, and the dashboard now charts every
   metric of baukit. Add `baukit_assertion_failures_total`, which appears when an assertion fails, and
   `baukit_feature_flag_evaluations_total`, which appears when a flag is read, unless the run does either. Also
   add the metrics of baukit crates you do not use. A failed run prints the names it found.

## Upgrading 0.33 to 0.34

There are no SQL migrations.

1. Pick up the new alert `BaukitPushReceiptsFailing` with the observability rules. `baukit-push` now
   emits `push_receipts_total{outcome}` (`delivered`, `token_dead`, `rejected`) for the tickets
   `poll_pending_receipts` settles. Nothing changes in product code.
2. `DatabaseConfig` has a new `listen_url` field. Add `listen_url: None` to struct literals that do not
   end in `..DatabaseConfig::default()`. A worker behind a transaction-mode pooler that calls
   `spawn_enqueue_listener` must give it a direct pool: set `<PREFIX>__DATABASE__LISTEN_URL` to the
   PostgreSQL read-write service (CNPG `<cluster>-rw`, not the `Pooler`) and build the pool with
   `baukit_ops::connect_pool_lazy(&database.listener_config())`. Through PgBouncer the listener connects
   and then hears nothing, so jobs wait for the idle poll.
3. Change the code that the generic ports break. Every baukit port returns `impl Future + Send`,
   `#[async_trait]` and the `*Future` aliases are gone, and services take their ports as type
   parameters instead of `Arc<dyn Port>`. See [generic-ports.md](generic-ports.md) for the work order
   and the old and new signatures crate by crate.
4. Port the generated backend to the same shape. `PortFuture` is gone and the template ports return
   `impl Future + Send`. `ItemService<R>` and `UserService<R>` are generic over their repository, and
   `ApiState<P>` and the handlers are generic over the `ApiPorts` bundle in `<app>-api`. The
   composition root `<app>-bin/src/compose.rs` names the production types in `ProductPorts`. Runtime
   choices are enums: `IdentityDeleter` over the Keycloak, Clerk and WorkOS deleters in auth flavors,
   and `ItemStore` over Postgres and the in-memory store without auth. MCP flavors call the free
   functions `tool_definitions()` and `tools_schema()`. Drop `async-trait` from the backend manifests.
   `templates/common/CHANGELOG.md` lists the files to copy for your flavor.
6. `baukit check` is stricter, so run it before you gate the upgrade:
   - `lints` requires 14 more clippy lints in `[workspace.lints.clippy]`: `redundant_clone`,
     `implicit_clone`, `assigning_clones`, `cloned_instead_of_copied`, `str_to_string`,
     `clone_on_ref_ptr`, `unnecessary_to_owned`, `needless_pass_by_ref_mut`,
     `large_types_passed_by_value`, `trivially_copy_pass_by_ref`, `ref_option`,
     `unnecessary_box_returns`, `rc_buffer` and `rc_mutex`, each at `warn`. Copy them from the
     backend template's `Cargo.toml` and fix what clippy reports. Most hits are `.clone()` on an `Arc`,
     which becomes `Arc::clone(&x)`.
   - `patterns` fails on `Clone::clone(&x)`, `Rc<RefCell<_>>` and `Box::leak` in production code
     (`rust-clone-call`, `rust-rc-refcell`, `rust-box-leak`). `rust-dyn-port`, `rust-async-trait` and
     `rust-boxed-future` are errors too, so an `Arc<dyn Port>`, an `#[async_trait]` or a
     `Pin<Box<dyn Future>>` outside a `Dyn*` bridge trait fails the check. Test code is exempt.
   - `template-files` fails when a tracked file carries a template version pin, such as
     `cached_baukit_checkout v0.33.0` in `scripts/quality-gate.sh`, that differs from
     `template_version` in `baukit.toml`. Update the pin; `--update` does not silence it.
   - In strict products, `baukit doctor` requires `scripts/gate_admission.py` and
     `scripts/gate_admission.test.py`, and rejects an invalid `[quality.admission]` section in
     `baukit.toml`.
6. TypeScript tests that stub `fetch` with one `Response` through `mockResolvedValue` fail on the retry
   under 0.33 and later, because the first attempt already read that body. Return a new response per
   call: `mockImplementation(() => new Response(...))`.

## Upgrading 0.32 to 0.33

There are no SQL migrations.

1. Change the code and queries that the suite rename breaks. See
   [suite-fixed-metric-names.md](suite-fixed-metric-names.md): the three suite metrics lose the app-id
   prefix, `SuiteServiceConfig` and `SuiteContext` drop `metric_prefix`, and
   `PostgresSuiteEventOutbox::new` drops its last argument.
2. Add `docs/threat-model.md`. `baukit doctor` now expects it in every product. Copy the starter from a
   `baukit new` with your product's flags and fill every `TODO(owner)` row, or add a `[doctor] waive`
   entry that says where your threat model lives.
3. Pick up the new alerts `BaukitPushDeliveryFailing`, `BaukitSuiteDeliveryFailing` and
   `BaukitSuiteEmissionSkipped` with the observability rules. `baukit-push` now emits
   `push_notifications_total{outcome}`.
4. Copy the client and test changes that `templates/common/CHANGELOG.md` lists for your flavor: the
   quiet token renewal on mobile, the shared `apiCooldown` for profile deletion (needs the
   `OriginCooldown` export of `@baukit/api-runtime`), and the process tests `tests/worker_process.rs`
   and, without auth, `tests/api_process.rs`.
5. `egress_requests_total` and `egress_request_duration_seconds` are in a scrape from `GuardedClient`
   construction, and `mcp_requests_total` and `mcp_request_duration_seconds` from mounting the MCP router.
   Remove any of the four you listed in your observability `KNOWN_GAPS_FILE`; verification fails on a fixed
   gap that is still listed. The zero series carry only `destination` (egress) or no label (MCP).
6. `PushError` has a new variant, `PushError::Refused { retry_after }`, for a send the egress client refused
   because its circuit is open or its in-flight limit is full. These used to arrive as
   `PushError::Transport` with `RetryClass::RetryAfter`, like a provider `429`. `PushError` is not
   `#[non_exhaustive]`, so an exhaustive `match` on it stops compiling until you add an arm. Treat it as a
   local back-off: wait `retry_after` and resend `unsent`; do not report it as provider rate limiting.
7. `@baukit/suite-client` reports a rejected authorize URL as `suite_authorize_url_rejected` (listed in
   `SUITE_CLIENT_ERROR_CODES`) instead of `suite_unavailable`. Add copy for it where your app maps suite
   error codes to messages.
8. `@baukit/api-runtime` holds a `429` with `Retry-After` for that method and path only, not the whole
   origin, and ignores network failures while the browser is offline. Tests that expected one `429` to
   block other routes need updating. Aborting a request's signal after the headers now also closes
   its streaming body, so an SSE reader sees an abort error instead of staying open.
9. `@baukit/sync-client`'s default retry no longer retries errors that are not a retryable
   `SyncTransportError`. A custom transport must throw `SyncNetworkError` (or another retryable
   `SyncTransportError`) for failures a retry can fix.
10. `ConfigLoader::load::<T>()` requires `T: Serialize` and layers the serialized `T::default()` under
    the file and the environment. Derive `Serialize` on your product config and on every product-owned
    section it embeds, and mark each secret field (`Secret<String>`, `Option<Secret<String>>`)
    `#[serde(skip_serializing)]`. The baukit sections (`SuiteConfig`, `PlatformConfig`, `McpConfig`,
    `PushConfig`, `CredentialVaultConfig`, `HubClientConfig`) already derive it. Setting one key of a
    section no longer resets its other fields to the section type's `Default`, so you can drop
    environment variables such as `<PREFIX>__SUITE__IDENTITY_CLAIM` that only restated your product's
    own default. Check sections that `#[serde(flatten)]` a baukit section and also declare one of its
    fields. A derived `Serialize` then writes that key twice, and in 0.33 the default layer keeps
    whichever comes last, so a flattened baukit default can replace your product's default without an
    error. From 0.34 `load` fails with `LoadError::ProductDefaults` and names the key path instead.
    Drop the duplicate field, or write `Serialize` by hand so each key appears once.
    From 0.34 the environment also reaches fields with a mixed-case rename such as `apiKey`
    (`<PREFIX>__CLIENT__APIKEY`), because `load` matches the lowercased key to the default layer.
    A `skip_serializing` field is not in that layer, so give it a lowercase name if it must come from
    the environment. Two keys that differ only by case now fail `load`.
11. On React Native `navigator.onLine` is undefined, so `OriginCooldown` counted airplane-mode failures
    and held the origin after reconnecting. `CooldownOptions` takes `isOffline`, which defaults to the
    `navigator.onLine` check. In the mobile app, pass an `isOffline` backed by `expo-network` and call
    `apiCooldown.reconnected()` when the device comes back online. Copy `mobile/src/network-connectivity.ts`
    and its test from the 0.34.0 mobile template, add `"expo-network": "57.0.3"` to `mobile/package.json`, and
    wire `apiCooldown` in `mobile/src/api.ts` the way the template does. Without auth, pass the same
    `apiCooldown` to `createApiRuntime` as `cooldown`.

There is no 0.33.1. Go straight to 0.34.0, which fixes these 0.33.0 bugs. Only the last one needs a
code change:

- `@baukit/api-runtime` 0.33.0 threw a network error for every `204`, `205` and `304` response in the
  browser, for example a `DELETE` that answers `204`.
- `@baukit/api-runtime` 0.33.0 broke every JSON response in Expo SDK 57 apps. `expo/fetch` answers with a
  stream body, and React Native's `Response` polyfill turned the re-wrapped body into the text
  `[object ReadableStream]`. jest cannot show this, because Node's `Response` reads streams, so run the
  Android e2e after the upgrade.
- `RateLimitScopeConfig` and `RateLimitFailMode` derive `Serialize`. Drop any `serialize_with` you wrote
  for them for step 10.
- A handler that stopped its own worker lost the attempt, so a job that kept killing the worker never
  reached `max_attempts`. If a handler stops the worker itself, by triggering shutdown and then
  returning a retryable error, return `JobError::retryable(..).stopping_worker()` instead. The runner
  records the attempt, then drains and returns `Ok(())` from `run`.

## Upgrading 0.31 to 0.32

Do the steps in this order. The `baukit-jobs` changes are expand-only, so a 0.31.x binary keeps running
against them. The suite probe migration is not: stop the 0.31.x suite delivery processes before you
apply it.

1. Add the new SQL migrations to your product and apply them before deploying the new binary:
   - `baukit-jobs` `0005_baukit_jobs_deferrals.sql`, `0006_baukit_jobs_concurrency_key.sql`,
     `0007_baukit_jobs_validate_checks.sql`, then `0008_baukit_jobs_running_key_index.sql`, which
     runs outside a transaction. Expand-only. The auth and worker templates ship them as `0012` to
     `0015`, after `0011_identity_erasure_operation_id_guard.sql`. See
     [job-deferrals-and-concurrency-keys.md](job-deferrals-and-concurrency-keys.md).
   - `baukit-erasure` `0003_erasure_operation_id_guard.sql` after `0002`, shipped in the auth template as
     `0011_identity_erasure_operation_id_guard.sql`. It only replaces a trigger function. See
     [erasure-subject-rule.md](erasure-subject-rule.md).
   - `baukit-suite` `006_suite_delivery_probes.sql`, then `007_suite_validate_link_checks.sql`, after
     jobs `0008`. Not expand-only. See
     [fail-closed-503-and-grace.md](fail-closed-503-and-grace.md).
   - On shared platform Postgres, set the session timeouts and connection limit on each owner role. See
     [startup-budget-and-postgres-timeouts.md](startup-budget-and-postgres-timeouts.md).
2. Change the code that the new Rust APIs break:
   - [egress-circuit-breaker.md](egress-circuit-breaker.md): `GuardedClient::new` takes a destination name,
     `EgressError` gains `CircuitOpen` and `Saturated`, and job handlers map them with `egress_job_error`.
     Delete product retry loops around `GuardedClient`.
   - [job-deferrals-and-concurrency-keys.md](job-deferrals-and-concurrency-keys.md): `JobStore` gains
     `heartbeat`, `release` and `queue_depth`, `oldest_pending_age` takes job types, and
     `RunnerError::LeaseLost` is gone.
   - [http-overload-and-drain.md](http-overload-and-drain.md): build the shutdown token from a
     `DrainBudget` and flush telemetry with `run_flush`.
   - [startup-budget-and-postgres-timeouts.md](startup-budget-and-postgres-timeouts.md): `DatabaseConfig`
     gains five timeouts, pools come from `baukit_ops::connect_with_backoff`, and
     `RedisRateLimitStore::connect_if_enabled` takes a startup budget.
   - [erasure-subject-rule.md](erasure-subject-rule.md): erasure rejects subjects with control characters
     at the call with `ErasureError::InvalidSubject`, and the worker fails operations itself.
   - [fail-closed-503-and-grace.md](fail-closed-503-and-grace.md): new variants on `RateLimitOutcome`,
     `IdentityDeletionError` and `RedisTestError`, `EntitlementError` from `Entitlements`,
     `PushSendError` from `PushSender::send`, and `HubClient::post_json` is gone.
3. Check the configuration that changed defaults:
   - [http-overload-and-drain.md](http-overload-and-drain.md): overload is shed with `503` after a 1 s
     queue wait, `shutdown.drain_timeout` defaults to 35 s, and the `baukit-app` chart refuses grace
     periods that leave no drain. Delete the API and worker Deployments once before the chart upgrade.
     With Flux, run `flux reconcile helmrelease <name> --force` afterwards. A plain resume left them
     missing.
   - [job-deferrals-and-concurrency-keys.md](job-deferrals-and-concurrency-keys.md): leases last 60 s and
     renew, and `worker.lease_duration_seconds` is gone from the worker template.
   - [startup-budget-and-postgres-timeouts.md](startup-budget-and-postgres-timeouts.md): a 60 s
     `startup.budget`, and `statement_timeout` must stay below `http.request_timeout`.
   - [fail-closed-503-and-grace.md](fail-closed-503-and-grace.md): a closed-mode rate-limit store error
     answers `503` instead of `429`, the JWKS stale grace is 1 h, and entitlements serve a stale snapshot
     until `grace_until`.
4. Run the new tests. The backend template adds `tests/postgres_outage.rs`, the worker template
   `tests/requeue_mount.rs` and `tests/worker_drain.rs` for `worker_drain_budget`, and `baukit-test` adds fault fixtures (`PostgresTestContainer::fault`,
   `RedisTestContainer::fault`, `start_toxiproxy`) for your own outage tests. Strict products copy the
   gate result cache (`scripts/gate_results.py` and its test) and add `[quality.cache] never` to
   `baukit.toml`, as `templates/common/CHANGELOG.md` describes. `baukit doctor` requires both files.
5. Update the web and mobile apps:
   - Run `build:sw` in `web` and `mobile`. The `@baukit/api-runtime` worker changed, and a stale
     service worker fails the PWA checks.
   - Copy `deploy/media-grants/njs/media-grant.js` into your edge config again if you keep a copy.
   - `SuiteSession` now rejects an `http` authorize URL. A QA or local build that links against a
     loopback hub sets `authorizeUrlPolicy: { allowLoopback: true }`. Without it, the app shows
     "Connected apps are unavailable".
   - `@baukit/api-runtime` cools an origin down after a `503` or `429` with `Retry-After`. A test that
     mocks one of those and then expects the next call to succeed gets `ApiUnavailableError` instead.
     Mock the `Retry-After` your server really sends, or build the client for that test with
     `cooldown: false`.

## Upgrading 0.30 to 0.31

Do the steps in this order. The database changes are expand-only, so the 0.30.x binary keeps running against the
new schema.

1. Add the new SQL migrations to your product and apply them before deploying the new binary:
   - `baukit-auth` `0003_baukit_auth_browser_session_record_ids.sql`. The auth template ships it as
     `0010_baukit_auth_browser_session_record_ids.sql`. See [boundary-hardening.md](boundary-hardening.md).
   - `baukit-suite` `005_suite_record_ids.sql`. See [boundary-hardening.md](boundary-hardening.md).
   - `baukit-push` `0005`, `0006`, then `0007`, which validates the `0005` check in its own transaction. See
     [push-install-secrets.md](push-install-secrets.md).
2. Change the code that the new Rust and TypeScript APIs break:
   - [job-lease-attempt.md](job-lease-attempt.md): `complete`, `record_failure` and `cancel` take a `&JobLease`.
   - [sync-pull-window.md](sync-pull-window.md): pull with a window, a `(revision, id)` cursor and a
     non-zero limit. A cursor above the owner's counter now gets `resync_required`.
   - [suite-correctness-hardening.md](suite-correctness-hardening.md): the standalone plan takes a membership
     port, and v2 return URL signing has a deploy order.
   - [client-identity-signals.md](client-identity-signals.md): subject-scoped sign-out and erasure signals,
     delimited web storage keys.
   - [rate-limit-client-ip-and-buckets.md](rate-limit-client-ip-and-buckets.md): client IP selection behind
     proxies, IPv6 buckets, `BudgetWindow::index` as `i64`.
3. Check the configuration that changed defaults:
   - [auth-verifier-hardening.md](auth-verifier-hardening.md): access tokens with `nonce` are rejected, and the
     JWKS refetch cooldown delays a new signing key by up to 30 seconds.
   - [hlc-drift-bound.md](hlc-drift-bound.md): remote timestamps more than 24 hours ahead are rejected.
   - [data-subject-client-credentials.md](data-subject-client-credentials.md): the data-subject API accepts
     only client-credentials tokens.
4. Run the stricter test suites. [security-suites-and-composed-api.md](security-suites-and-composed-api.md)
   lists the new probes and the `compose_api` move in the backend template.

## Reference

- [authoring-sql-migrations.md](authoring-sql-migrations.md): how to write a migration that is safe on a database
  serving traffic.
