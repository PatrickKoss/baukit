# Changelog

All notable changes to `baukit-test` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

### Added

- `PullConformanceOptions`, `check_pull_conformance_with` and `assert_pull_conformance_with` configure how many tables a pull page merges and the limit per table.

## [0.54.0] - 2026-12-31

### Added

- `InMemoryCredentialUsage` (with `reserve_spend`, `return_spend`, `writes`, `spent` and `SpendRefusal`), `InMemoryPendingActionStore` and `InMemorySelectableObjects`. The in-memory token and grant fakes store daily limits and chosen objects.
- `check_access_table_with_callers`, `assert_access_table_with_callers` and `AccessTableCaller` check an access table with one account per request.
- `OperationFixtures::query` sends a query string to one operation.
- `InMemorySelectableObjects::fail_with` makes the fake return an error.

### Changed

- `check_access_table` calls `AsksFirst` routes and lists them in `AccessTableReport.unasked`.
- The job store conformance suite requires a new claim number per claim and refuses a released lease.
- `StartContainer::start_container` pulls a missing image again, twice at most, when the registry answers 429 or 5xx or the connection drops.
- `baukit-test` now depends on `baukit-audit`.
- The suite fixture `error-codes.json` lists `unavailable`.

## [0.53.0] - 2026-12-29

### Added

- `check_access_table` and `assert_access_table` call every route of an `AccessTable` without the right it needs, and name each handler outside the `enforce_access` layer. The callers are API tokens, so the router keeps its client grant check.
- `MockOidcServer::issue_client_session` issues a session of a named OAuth client. Its access tokens carry `azp` and `client_id`, also after a refresh.
- `InMemoryClientGrantStore` implements `ClientGrantStore`. It matches the PostgreSQL store on generated command streams.
- `InMemoryApiTokenStore` lists at most 200 tokens and active ones first, like `PostgresApiTokenStore`.
- `rejected_value_error` returns a database error whose message repeats a value of a row. `assert_failure_logged_once` checks that such a failure wrote one log line, with the SQLSTATE and without the value.

### Fixed

- With the feature `trace-validation`, a PostgreSQL fixture with an app role creates `baukit_trace_events` with the login of the migrations and lets the app role read and insert. Before, the first traced write failed with SQLSTATE 42501.

## [0.52.0] - 2026-12-25

### Added

- `check_entitlement_cache_conformance` also checks answers that nobody can order and rows that get the same content again. A cache that compares the content of a row instead of its version fails it.
- `InMemoryApiTokenStore` matches `PostgresApiTokenStore`: `list_for_owner` breaks `created_at` ties by descending id, `create` with a taken id or digest fails with `ApiTokenStoreError::Internal` and keeps the first token, and `with_active_token_limit` caps active tokens per owner.
- Breaking: `InMemoryApiTokenStore::create` no longer overwrites a token whose id or digest is taken; it returns `ApiTokenStoreError::Internal`.
- `InMemoryApiTokenStore::expire_at` gives a stored token an earlier expiry, for a test in which a token expires between two requests. Before, such a test created the token a second time.
- `start_postgres`, `start_redis` and `KeycloakTestContainer::start` repeat a container start that rootless Docker refuses because of a taken port, also when Docker picks the port. `start_with_stable_ports(|[]| request)` does the same for a request of your own.
- `baukit-test` re-exports `FirstSeen`, `IdTaken` and `postgres_timestamp` from `baukit_core::fake`.
- Breaking: `assert_differential` and `check_differential` take a function that returns a new command generator, and call it once per seed. Write `|| generate` where you passed `generate`. A generator that keeps state, such as the ids it handed out, no longer carries it into the next seed, where it hid a planted bug.
- `protocol::lease_conformance` checks a lease table of the product: one claim wins a row, and a claim that lost it can no longer write. Implement `protocol::LeaseStore` for the table. `check_lease_conformance` returns the violation instead of a panic.
- `CuttableLink` (feature `sqlx-postgres`) is a link to PostgreSQL that drops its connections without closing them, to test that background work ends when no answer comes.

### Changed

- Breaking: `check_identity_erasure_conformance` checks that a key another subject used erases like an unused key. It no longer expects 409 for it. The check now erases `foreign_subject` at the end, so do not use that subject afterwards.
- The Keycloak fixture runs the rebuilt image of Keycloak 26.8.4, which fixes CVE-2026-149235 in NSS.
- The README shows how a product runs its tests with the login of the API, which has only the rights that the migrations grant.
- Breaking: `PurgeHorizonAdapter` needs the type `Position` and the methods `push_deletion` and `pull_page`. `check_purge_horizon_conformance` now also runs a full resync over several pages, a purge between two pages, and deletions from clients with a wrong clock.

## [0.51.4] - 2026-12-23

### Fixed

- The Keycloak fixture runs Keycloak 26.8.4.
- `assert_job_store_conformance` checks that `record_failure` refuses a retryable failure of a job with a cancellation request. A `JobStore` of your own that puts such a job back to pending now fails it.
- The Redis Sentinel fixture publishes every node on the host and announces it on `127.0.0.1`, so it works with a rootless Docker daemon.
- Fixtures with stable host ports, among them Redis Sentinel, take other ports when the Docker daemon refuses one as already in use. A rootless daemon can hold a port that looks free on the host.
- `reserve_host_port` keeps its port reserved until the test process exits. While a test had stopped its container, another test on the same host could get the same port, and the restart failed with "port is already allocated".
- Dropping a `PostgresTestDatabase` inside a Tokio runtime no longer blocks the runtime's thread. A background task that was still logging in to PostgreSQL could not finish, `DROP DATABASE` waited for it, and every test on the same server stalled for up to 30 s. The database is now gone when the runtime has shut down. Await `drop_database()` to have it gone earlier.
- A `PostgresTestDatabase` that cannot drop its database logs an error.
- The Keycloak fixture waits 300 s instead of 180 s for the server, which starts slowly on a busy host.

### Added

- `check_entitlement_cache_conformance` (feature `platform-conformance`) checks which hub answer wins in an `EntitlementCache`.
- `start_with_stable_ports` starts a container on host ports that the Docker daemon accepted.

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

- Share Redis (`BAUKIT_TEST_REDIS_URL`) and Keycloak (`BAUKIT_TEST_KEYCLOAK_URL`) containers and clone per-test PostgreSQL databases from a migrated template database on `BAUKIT_TEST_POSTGRES_SERVER_URL`.

## [0.51.0] - 2026-12-18

## [0.50.0] - 2026-12-17

## [0.49.3] - 2026-12-17

## [0.49.2] - 2026-12-16

## [0.49.1] - 2026-12-16

## [0.49.0] - 2026-12-15

## [0.48.0] - 2026-12-14

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

- `AuthNegativeCase::sessions_only` also sends an OAuth access token with `client_id` and `scope` and one with the header `typ: at+jwt`, which a verifier for session tokens such as `ClerkVerifier` must refuse. It is off by default, because OIDC and WorkOS access tokens may look like this.
- `AuthNegativeCase::without_audience` mints session tokens without `aud`, and `AuthNegativeCase::claim` adds a claim such as `azp` to every token. A product with `ClerkVerifier` or `WorkOsVerifier` and no configured audience can now pass the auth negative suite.
- Breaking: the closure of `check_credential_probe_conformance` and `assert_credential_probe_conformance` takes the request timeout as its second argument, and the suite calls it more than once. Pass it to the adapter: `|origin, timeout| adapter(origin, timeout)`. Before, the one short timeout of the adapter applied to every case, so on a loaded machine a case with a response could fail with `timeout`.
- `MockOidcServer::mint_with_type` mints a token with a chosen `typ` header.
- `nested_loop_connect_options` returns connect options under which PostgreSQL joins with nested loops. A batch statement whose limited `SELECT` stands inside `IN (...)` breaks its limit under them, so a product can test its own purges.

## [0.46.0] - 2026-12-14

- `PostgresAppRole::with_migration_grants_only` leaves out the fixture's grants on every table, so a test fails when a migration forgets a grant of the runtime role.
- `check_same_key_race` and `assert_same_key_race` send one keyed request twice and let the second one commit
  between the replay lookup and the write of the first. They fail when the write does not check the key
  again. `SameKeyGate` holds the first request after its lookup.
- `check_subject_erased` and `assert_subject_erased` run a product's erasure and then search every string, uuid, json and jsonb column of every table for the subject and the user ids. Tables that may keep them come from `data-inventory.toml`. A failure names the table, the column and the number of rows.
- `check_clock_skew` runs a repository test with the app clock one minute behind the database clock and one
  minute ahead of it. `SkewedClock` is the clock it hands to the test.
- Breaking: `ReplaySetup::clock` is a `replay::ReplayClock`, which returns the readings a `baukit_core::capture::CapturedClock` recorded. It was a `SimClock` at the arrival time, so a response with a server timestamp never matched.
- `check_credential_probe_conformance` counts an `egress.request` span that another test in the same process opened first. Under plain `cargo test` it could report that the adapter opened none.

## [0.45.0] - 2026-12-13

### Added

- `OperationFixtures::path_value_for` sets a path value for one route, for documents where `{id}` names a
  different resource on each path.
- `assert_permission_table` and `check_permission_table` call every documented operation as every
  caller of a `PermissionTable` and compare the outcome: allowed, 401, 403 or 404. An operation
  without a row fails, and so does a row for an operation that is gone.
- `MockOidcServer::register_client` registers a client with one authentication method (`MockClientAuth`: none, `client_secret_basic`, `client_secret_post` or a client assertion). The server then requires that method for every grant and for introspection, and answers `invalid_client` otherwise.
- `MockOidcServer` serves an introspection endpoint and lists it in discovery.
- `MockOidcServer::trust_assertion_issuer` accepts client assertions of another issuer. The server checks the signature, issuer, audience, subject and expiry.
- `rotate_client_secret`, `rotate_client_secret_with_overlap` and `retire_previous_client_secret` rotate a registered secret. `set_wrong_secret_answer` makes the token endpoint answer a wrong secret as Keycloak does, with 401 and `unauthorized_client`.
- `KeycloakTestContainer::set_client_secret` changes a client secret in the running realm. `KeycloakTestError::UnknownClient` is new.
- `KeycloakTestContainer::user_id` looks a user up by exact username, and `base_url` returns the root URL for an adapter that calls the admin API.
- `REDIS_IMAGE_TAG` and `reserve_host_port` are public, for tests that start their own Redis topology.

### Changed

- `start_toxiproxy` waits until the API answers. It waited for a log line that Toxiproxy writes before it listens, so the first request could fail with `Connection reset by peer`.
- `MockOidcServer` form-decodes both parts of an HTTP Basic credential, as RFC 6749 (section 2.3.1) requires. A test that sends a secret with `+` or `%` in plain must encode it.
- `MockOidcServer` refuses a refresh token that another client presents, with `invalid_grant`.
- `REDIS_IMAGE_TAG` is Redis 8.12.2.

## [0.44.0] - 2026-12-12

- `PostgresTestOptions::with_stable_host_port` and `start_redis_with_stable_port` take a host port from 20000 to 29999. They took one from the ephemeral range, which Docker also assigns from, so a container started at the same time could bind it first and the fixture failed with `port is already allocated`.

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

- `SimClock` implements the `baukit-core` `Clock` on tokio's paused clock, and `SeededSecretRng` (feature `test-support`) is a repeatable `SecretRng`.
- `check_differential` and `assert_differential` run one seeded command stream against two implementations of a port, step by step, and on the first disagreement print the shortest failing stream with what each side returned.
- `check_job_store_conformance` and `assert_job_store_conformance` (new feature `job-conformance`) check a `JobStore` for claim order, idempotency keys, lease expiry, retries, cancellation, heartbeats and per-key limits.
- `assertions::check()` fails a test on the `always!` and `unreachable!` failures of `baukit-trace` the process recorded, and `assertions::failures()` returns them.

## [0.42.0] - 2026-12-11

- `assert_routes_traced` and `check_routes_traced` (feature `observability`) send one request per OpenAPI operation, with `PLACEHOLDER_PATH_VALUE` in path parameters, and fail on an operation without an `http.request` span carrying its `http.route`. A 401 passes when the span exists.
- `assert_jobs_traced` and `check_jobs_traced` (new feature `jobs`) run each registered job kind once and fail on a kind without a `job {kind}` span.
- `check_credential_probe_conformance` requires an `egress.request` span in every case. An adapter that calls the provider without `baukit_egress::GuardedClient` now fails.

- `BAUKIT_TEST_POSTGRES_SERVER_URL` (`SHARED_SERVER_URL_VAR`) names a shared PostgreSQL server. `PostgresTestOptions::start` then creates, prepares and later drops one database per fixture on it instead of starting a container. `BAUKIT_TEST_DATABASE_URL` still wins when both are set.
- `PostgresTestOptions::with_own_container` keeps a container for fixtures that pause, stop or network their server, or change roles. `with_stable_host_port` implies it.

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

## [0.37.0] - 2026-12-03

- `start_container` bounds image inspect, image pull and container create, and the new `InspectContainer` trait bounds host and port inspects. A stalled Docker daemon now fails with a `ContainerStepTimeout` naming the step and elapsed time instead of hanging the test. The baukit fixtures use the bounded inspects.
- The watchdog cleanup test's child logs each Docker call to stderr, and a start timeout includes `docker ps` for the child's pid label.

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

- `capture_default` and `with_capture` install a thread-local tracing subscriber that still sees
  events from callsites another test thread hit first. Use them instead of
  `tracing::subscriber::set_default` and `with_default` in parallel tests.
- Operability conformance helpers: `assert_log_hygiene` and `assert_dependency_readiness` in the
  default build, and `assert_trace_continuity`, `assert_route_observability` and
  `assert_job_observability` behind the new `observability` feature. Each has a `check_*` form that
  returns the violations.

## [0.35.1] - 2026-12-01

- With `sqlx-postgres`, the PostgreSQL fixture bounds each connect attempt to 10 s. A server that
  accepted TCP and never answered the startup message used to stall the fixture past its 60 s
  readiness deadline.

## [0.35.0] - 2026-12-01

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

- Breaking: `IdentityErasureAdapter` methods return `impl Future + Send` instead of `ErasureFuture`, and `InMemoryApiTokenStore::with_service()` returns `ApiTokenService<Self>`. See `docs/migrations/generic-ports.md`.
- Breaking: `DataSubjectConformanceAdapter` drops `#[async_trait]`. Its methods return `impl Future + Send`; remove the attribute from adapter impls. The crate no longer depends on `async-trait`.

## [0.33.0] - 2026-11-28

## [0.32.0] - 2026-11-27

- Worker conformance accepts `worker_job_runs_total{outcome="cancelled"}`.
- Fault fixtures: `PostgresTestContainer::fault` and `RedisTestContainer::fault` return `PostgresFault` and `RedisFault` handles that stop, start, pause and resume the container. `PostgresTestOptions::with_stable_host_port` and `start_redis_with_stable_port` keep the URL valid across restarts. `RedisSentinelTestContainer::master_fault` pauses the master like a partition.
- Toxiproxy fixture: `start_toxiproxy` runs `ghcr.io/shopify/toxiproxy` pinned by digest. `Toxiproxy::proxy` and `proxy_container` return a `ToxiproxyProxy` that adds and removes `Toxic` latency, reset-peer and timeout faults or disables the link.
- Breaking: `stop_master` fails with the new `RedisTestError::Fault` instead of `RedisTestError::Container`.

## [0.31.0] - 2026-11-26

- Breaking: `check_auth_negative_suite` fails on operations documented without security unless the case lists them with `.public(method, path, reason)`, sends 11 invalid credentials instead of 5, requires `WWW-Authenticate` on the missing-token 401, and fails a route that also rejects a valid token. See `docs/migrations/security-suites-and-composed-api.md`.
- Breaking: `check_cross_tenant_denied` probes operations without path parameters for leaks. `.owner(token)` re-reads each resource as its owner before and after the other tenant's request and fails when the body changed. `OperationFixtures::request` takes raw `Authorization` header values.

## [0.30.6] - 2026-11-26

## [0.30.5] - 2026-11-26

- The vendored suite `link-protocol.json` adds return URL vectors for the `-dev` variant scheme and its lookalikes.

## [0.30.4] - 2026-11-25

## [0.30.3] - 2026-11-24

## [0.30.2] - 2026-11-24

## [0.30.1] - 2026-11-24

## [0.30.0] - 2026-11-23

- `PostgresMigrationOwner` and `PostgresTestOptions::with_migration_owner` (also on `PostgresTestDatabases`) apply migrations as a login role that owns the database and has the rights a CNPG owner has: no superuser, `CREATEDB`, `REPLICATION` or `BYPASSRLS`. A migration that only works as a superuser, such as `CREATE ROLE` or `CREATE EXTENSION file_fdw`, now fails with `PostgresTestError::Migrate` in the test instead of in the cluster's migrate Job. `with_create_role()` adds `CREATEROLE` for products with `[postgres] owner_create_role = true`. Read the owner URL from `owner_connection_url()` on the container or the per-test database. `start_postgres_with_owner_migrations(path, owner)` is the shorthand the templates use. An app role set with `with_app_role` gets default privileges on the owner's objects. Without an owner, migrations still run as the superuser.

## [0.29.0] - 2026-11-23

- Require sqlx 0.9.1. sqlx-postgres 0.9.0 counted a transaction only after `BEGIN` returned, so a `begin()` future dropped mid-await left the server connection inside a transaction. The pool then handed that connection to the next borrower, whose statements ran inside it. 0.9.1 counts the transaction before sending `BEGIN`, and products resolve it through this crate's minimum.

## [0.28.8] - 2026-11-22

## [0.28.7] - 2026-11-22

## [0.28.6] - 2026-11-22

## [0.28.5] - 2026-11-22

## [0.28.4] - 2026-11-19

## [0.28.3] - 2026-11-19

## [0.28.2] - 2026-11-18

## [0.28.1] - 2026-11-18

- `KeycloakTestContainer` runs Keycloak 26.8.2 pinned by digest instead of 26.8.0. The PostgreSQL default moves from `18.6-alpine` to `18.7-alpine` and Redis from `8.10.2-alpine` to `8.10.3-alpine`, both pinned by digest.

## [0.28.0] - 2026-11-17

- BREAKING: chrono is replaced by jiff 1.0. `PurgeHorizonAdapter::write_tombstone` and `purge_batch` take `jiff::Timestamp`, and the data-subject conformance clock uses `jiff`. See the type mapping in `cli/CHANGELOG.md`.

## [0.27.4] - 2026-11-17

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

## [0.25.0] - 2026-11-13

## [0.24.0] - 2026-11-12

## [0.23.0] - 2026-11-12

- `PostgresTestDatabases::create_from_template` clones a database with `CREATE DATABASE ... TEMPLATE`, and `drop_named` runs `DROP DATABASE IF EXISTS ... WITH (FORCE)`. Both take a `PostgresDatabaseName`, which accepts only `[a-z_][a-z0-9_]*` up to 63 bytes, so test-support crates no longer need `AssertSqlSafe` for generated database names. `PostgresTestDatabase::as_template` names a database created by `create`. A bad name fails with the new `PostgresTestError::InvalidDatabaseName`.

## [0.22.0] - 2026-11-11

## [0.21.0] - 2026-11-10

## [0.20.0] - 2026-11-10

## [0.19.2] - 2026-11-08

### Fixed

- Fixture containers start through `StartContainer::start_container`, which serializes only the first start in a process. Concurrent first starts could panic with `internal error: entered unreachable code` inside conquer-once 0.4.0, which testcontainers' `watchdog` feature uses to register containers.

## [0.19.1] - 2026-11-08

## [0.19.0] - 2026-11-07

### Added

- `assert_cross_tenant_denied` / `check_cross_tenant_denied` walk every OpenAPI operation with a path
  parameter, substitute principal A's ids and call as principal B against an axum `Router` or a base URL.
  Any status outside the denied set (403, 404 by default) or a leak marker in the body fails. A path
  parameter without a fixture id fails, and exclusions need a reason that every run prints.
- `assert_auth_negative_suite` / `check_auth_negative_suite` send a missing token, an expired token, a token
  for another audience, a token signed by an unknown key and an `alg: none` token to every operation that
  declares security, and require 401 for each.
- `test_http_client()` returns the raw `reqwest::ClientBuilder` that tests use to drive servers under test. It is the one place in test support that builds a raw client, so the `disallowed-methods` lint for raw `reqwest` constructors needs no suppression elsewhere.

### Security

- `KeycloakLogin` redacts the password in `Debug` output.

## [0.18.3] - 2026-11-07

## [0.18.2] - 2026-11-06

## [0.18.1] - 2026-11-05

## [0.18.0] - 2026-11-05

## [0.17.1] - 2026-11-03

## [0.17.0] - 2026-11-02

## [0.16.0] - 2026-11-02

- Added `KeycloakTestContainer`, which imports a realm export into a disposable Keycloak 26.8.0 and returns access tokens from a PKCE login (`KeycloakLogin`).

## [0.15.0] - 2026-11-02

- Breaking: `check_identity_erasure_conformance` takes `&IdentityErasureRoutes` after the adapter, and `IdentityErasureAdapter` replaces `delete`, `status` and `resolve` with one `request(subject, IdentityErasureRequest { method, path, idempotency_key })`. `IdentityErasureRoutes::default()` is the template's `DELETE /me`, `GET /me/erasures/{operation}` and `GET /me`; a product with other routes, such as `POST /v1/me/erasure`, passes them instead of serving fixture routes. A status path without `{operation}` fails the check before any request. The train takes a minor bump.

## [0.14.1] - 2026-11-01

## [0.14.0] - 2026-11-01

- Breaking: the aliases `trimmed_text_length` and `compact_document_bytes` are gone. Use `trimmed_unicode_scalar_count` and `compact_json_utf8_bytes` from `baukit_core::limits`. The train takes a minor bump.

## [0.13.0] - 2026-10-31

## [0.12.2] - 2026-10-31

## [0.12.1] - 2026-10-31

## [0.12.0] - 2026-10-30

## [0.11.3] - 2026-10-28

## [0.11.2] - 2026-10-28

## [0.11.1] - 2026-10-24

## [0.11.0] - 2026-10-22

## [0.10.32] - 2026-10-21

- Fix part responses in the controlled target for terminal exports without parts
  and unknown parts after expiry. Both return the contract's 404 instead of 409 or 410.

- Add HTTP service conformance checks behind `data-subject`, with router and
  base URL transports, product fixture controls, typed requirement failures and
  an assertion wrapper. Check auth, validation, replay, receipts, export parts
  and response privacy against the controlled target and deliberate faults.

- Add the `data-subject` feature with a controlled HTTP target for client tests,
  signed receipts, scripted outcomes and faults, export parts, key rotation and
  private in-memory request observations.

## [0.10.31] - 2026-10-20

- Release the coordinated baukit 0.10.31 train.

## [0.10.30] - 2026-10-20

- Release the coordinated baukit 0.10.30 train.

## [0.10.29] - 2026-10-15

## [0.10.28] - 2026-10-14

- Enable testcontainers cleanup on SIGINT, SIGTERM, and SIGQUIT.
- Label container fixtures with their process, PID namespace, host, binary, worktree,
  and start time. Expose `container_labels()` for containers started directly by tests.
- Add `scripts/reap-test-containers.sh` to remove labelled orphan containers after SIGKILL
  or other interrupted cleanup, with a dry run and hourly systemd timer example. Require
  matching host and PID namespace labels before cleanup, and skip remote `DOCKER_HOST`
  endpoints.

## [0.10.27] - 2026-10-14

## [0.10.26] - 2026-10-13

## [0.10.25] - 2026-10-13

## [0.10.24] - 2026-10-13

## [0.10.23] - 2026-10-12

## [0.10.22] - 2026-10-12

## [0.10.21] - 2026-10-12

## [0.10.20] - 2026-10-12

## [0.10.19] - 2026-10-11

## [0.10.18] - 2026-10-11

## [0.10.17] - 2026-10-11

## [0.10.16] - 2026-10-11

## [0.10.15] - 2026-10-11

## [0.10.14] - 2026-10-11

## [0.10.13] - 2026-10-10

- Embed the shared suite error code fixture and its checksum.

## [0.10.12] - 2026-10-10

### Changed

- The suite payload-validator corpus now includes the `rail-runner` mode from the current Schlauzug catalog.

## [0.10.11] - 2026-10-10

## [0.10.10] - 2026-10-10

## [0.10.9] - 2026-10-10

## [0.10.8] - 2026-10-09

## [0.10.7] - 2026-10-09

## [0.10.6] - 2026-10-09

## [0.10.5] - 2026-10-08

## [0.10.4] - 2026-10-08

## [0.10.3] - 2026-10-08

## [0.10.2] - 2026-10-08

## [0.10.1] - 2026-10-08

- Enable webhook signing directly when the suite test helpers are used.

## [0.10.0] - 2026-10-08

- Add peer metadata validation vectors shared by the Rust registry and TypeScript client.
- Add the `suite` feature with protocol fixtures, a scripted receiver and a second app served through an in-process router.

## [0.9.0] - 2026-10-07

- Add an explicit Sentinel failover trigger. Allow the failover state machine to survive a TILT pause without extending the fixture deadline.

## [0.8.0] - 2026-10-07

## [0.7.4] - 2026-10-06

## [0.7.3] - 2026-10-05

- Check the `job_kind` label in worker metric conformance.

- Resolve foreign-key inventory names to schema-qualified tables. A same-named table in another schema still requires cascading deletion.
- Products using testcontainers 0.28 must replace testcontainers-modules 0.15 with GenericImage because their exact Bollard stubs dependencies conflict.

- Use aws-lc-rs for cryptographic operations instead of a second ring dependency. Keep the supported algorithms and wire formats.

- Use testcontainers 0.28 for Docker fixtures. Replace the modules dependency with GenericImage definitions because the latest published modules still require 0.27. Keep the PostgreSQL and Redis readiness checks.
- Wait for both initial serializable transactions to finish in the live-row-cap race test before retrying the rejected transaction.

## [0.7.2] - 2026-10-04

## [0.7.1] - 2026-10-04

- Keep testcontainers 0.27 with testcontainers-modules 0.15. The 0.28 dependency graph conflicts through Bollard's exact stubs pin.

## [0.7.0] - 2026-10-04

- Update the Redis and Sentinel fixture images to `8.10.2-alpine`, matching generated products. PostgreSQL remains on `18.6-alpine`.

### Changed

- Use caret requirements for third-party Rust dependencies so products can take compatible
  updates. Keep Baukit crate versions exact.

### Added

- Add a scripted identity account deleter and endpoint erasure conformance checks.
- Add authorization-code and client-credentials grants to `MockOidcServer`.
  `issue_authorization_code` replaces an interactive authorize endpoint in
  tests. Codes require an S256 PKCE proof, bind the client and redirect URI,
  expire after five minutes, and can be exchanged once. Code exchange returns
  an access/refresh session. `register_client_credentials` registers a client
  for HTTP Basic or form authentication and issues access tokens without
  refresh tokens. Invalid grants and credentials return OAuth errors.

### Fixed

- Wait for replica synchronization before exposing a Sentinel fixture, and
  compare the full master address when waiting for failover. The failover
  test now checks recovery on one store call after Sentinel publishes the
  promotion, without retrying the assertion.
- Disable the `ring` default in both testcontainers and testcontainers-modules
  and select `aws-lc-rs`. Products must do the same for their container test
  dependencies and use sqlx `tls-rustls-aws-lc-rs`. This keeps rustls client
  and server builders from panicking when they select a crypto provider.

### Changed

- Pin the default PostgreSQL image to `18.6-alpine`. The image override test
  uses `18.6-alpine3.23`, so all PostgreSQL fixture tests run on 18.6.
- Check the versioned data directory, enabled checksums, SCRAM password
  encryption, and SQLx migrations against PostgreSQL 18.6.

## [0.6.0] - 2026-10-02

## [0.5.2] - 2026-09-30

### Added

- Add `assert_request_matches_openapi` and `check_request_matches_openapi` with
  `ObservedRequest`. They check a request body's media type and JSON body against the operation's
  `requestBody`, resolving `components.requestBodies` references, and treat an empty body as
  missing only when the request body is `required`.

### Breaking

- Rename `OpenApiResponseError` to `OpenApiContractError`. Request and response checks now share
  it, and its location names either the response status or `request`.

- Remove `webhook_signing_input`, `sign_webhook_hmac_sha256`, and `verify_webhook_hmac_sha256`.
  They moved unchanged to `baukit_core::webhook_signature` (feature `webhook-signature`), so tests
  and production code share one implementation. Import them from there. The signature vector test
  moved to `baukit-core`.

## [0.5.1] - 2026-09-29

## [0.5.0] - 2026-09-28

### Added

- Publish `fixtures/webhooks/signature-v1.json`, signing and verification vectors for the
  `baukit-webhook-v1` HMAC-SHA256 signature. A test runs them against
  `webhook_signing_input`, `sign_webhook_hmac_sha256`, and `verify_webhook_hmac_sha256`.
- Add `PostgresTestOptions` to start the PostgreSQL fixture with another image
  and tag, a login app role without superuser or `BYPASSRLS`, and migrations.
  `start_postgres` and `start_postgres_with_migrations` keep their signatures
  and now delegate to it.
- Add `PostgresTestContainer::create_database` and `PostgresTestDatabases` for
  one database per test on a shared container or on an external server such as
  `DATABASE_URL`. Each `PostgresTestDatabase` drops its database when it drops.
- Add `MockOidcServer::jwks_url` for verifiers built with `from_jwks_uri`, and
  `MockOidcServer::mint_with_key_id` to sign with the active key under an
  unpublished `kid`. Document the existing `jwks_request_count` and
  `set_jwks_delay` for JWKS cache tests.
- Add `check_purge_horizon_conformance` and `assert_purge_horizon_conformance` with the
  `PurgeHorizonAdapter` trait, `PurgeHorizonPull`, and `PullPause`. The check covers horizon
  monotonicity, batch limits, a purge racing an open pull, cursors at and below the horizon, owner
  isolation, and erasure.
- Re-export `assert_openapi_camel_case` and `check_openapi_camel_case` from `baukit-openapi`.
- Add `check_replay_safe_mutation_conformance` and `assert_replay_safe_mutation_conformance` with
  the `ReplaySafeMutationAdapter` trait, `ReplayRequest`, `ReplayOperation`, `ReplayOutcome`,
  `ReplaySnapshot`, `CommitCheckpoint`, `InjectedRollback`, `ReplayConformanceInputs`, and
  `ReplayConformanceError`. The check covers a lost response, equivalent and changed input,
  simultaneous requests with one key, owner and operation isolation, rollback before commit, a
  crash after commit, expiry, bounded cleanup, and erasure.
- Add `assert_response_matches_openapi` and `check_response_matches_openapi` with
  `ObservedResponse` and `OpenApiResponseError`. They check a real response's status, media type,
  and JSON body against its operation in a serialized OpenAPI 3.1 document, using JSON Schema
  2020-12 with format validation. The crate now depends on `jsonschema` 0.58.1 without default
  features.

### Changed

- `InMemoryApiTokenStore` stores `ApiTokenRecord::grants` on the token and
  keeps the latest `last_used_at` when touches arrive out of order.

- Break: `PostgresTestError` gains `InvalidAppRole`, `InvalidConnectionUrl`,
  and `Setup` variants. Exhaustive matches on it must handle them.
- Break: `check_auth_router_conformance` now expects the
  `error_description="expired"` and `error_description="invalid"` bearer
  challenges that `baukit-auth` sends.
- With `sqlx-postgres`, the container fixture now waits until PostgreSQL
  accepts a connection before it returns.
- Break: `check_auth_router_conformance` expects `requestId` in the unauthenticated error
  envelope instead of `request_id`.

## [0.4.0] - 2026-09-12

## [0.3.0] - 2026-09-04

### Added

- Add a PostgreSQL live-row cap race check for concurrent last-slot creates,
  updates at capacity, soft-delete release, live counts, and stable limit codes.
- Add PostgreSQL inbox conformance checks for scoped replay, real concurrent
  replay, transaction rollback, owner isolation, and durable outcomes.
- Add HMAC-SHA256 webhook signing helpers and a bounded scripted HTTP receiver
  for retry and idempotency tests.
- Add a scripted credential-probe HTTP server and a provider-neutral
  conformance suite for health mapping, retry hints, timeouts, invalid data,
  and response bounds.

### Changed

- Reuse the production resource-budget measurements from `baukit-core` while
  keeping the existing test-helper names available.
- Let `InMemoryApiTokenStore::fail_with` script typed internal failures and
  policy rejections after the `ApiTokenStore` error contract changed.

## [0.2.1] - 2026-09-03

## [0.2.0] - 2026-09-03

### Added

- Add resource-limit conformance helpers for boundary checks, ingress parity,
  stable reason codes, update-at-capacity behavior, and soft-delete recovery.

## [0.1.2] - 2026-09-01

## [0.1.1] - 2026-09-01

### Changed

- Pin the PostgreSQL test container to PostgreSQL 18 Alpine.

## [0.1.0] - 2026-08-25

### Added

- First public release of `baukit-test`.
