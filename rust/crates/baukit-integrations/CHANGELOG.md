# Changelog

All notable changes to `baukit-integrations` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

## [0.53.0] - 2026-12-29

### Fixed

- The error of the PostgreSQL store for token renewals shows the SQLSTATE, table and constraint instead of the message of the database, which can hold values of a row.

## [0.52.0] - 2026-12-25

### Added

- Feature `token-renewal` with `TokenRenewals`, which renews the tokens of a connected provider. One renewal per connection runs at a time over all instances, in a task that a dropped job does not end. Only the database write is repeated, and it replaces only the tokens that the renewal read, so a disconnect stays. The product implements `TokenProvider`. `PostgresRenewalStore` needs the new migration `0002_baukit_integrations_token_renewals.sql`.
- `read_token_answer` tells which answers of a token endpoint mean that the owner has to connect again and which mean to try later.
- Metric `integration_token_renewals_total{outcome}`.

### Changed

- `InMemoryOAuthStateStore` stores `expires_at` to the microsecond, as `PostgresOAuthStateStore` does, so a consumed flow and a purge see the same expiry in both. `PostgresOAuthStateStore::insert` refuses a state hash that was already consumed, as the in-memory store did; before, it stored the flow and the next consume failed on the used marker. `tests/adapter_vs_fake.rs` holds both stores equal on generated command streams.

## [0.51.4] - 2026-12-23

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

## [0.51.0] - 2026-12-18

## [0.50.0] - 2026-12-17

## [0.49.3] - 2026-12-17

## [0.49.2] - 2026-12-16

## [0.49.1] - 2026-12-16

## [0.49.0] - 2026-12-15

## [0.48.0] - 2026-12-14

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

- Fix: the purges of `oauth_states` and `oauth_states_used` keep their batch size. PostgreSQL could run the limited `SELECT` inside `IN (...)` once per row, and one batch then deleted every expired row.

## [0.46.0] - 2026-12-14

- `oauth_state::postgres::purges` lists the purges of `oauth_states` and `oauth_states_used` for the maintenance run.

## [0.45.0] - 2026-12-13

- Breaking: `OAuthStateError::InvalidInput` is new. `start` and `start_at` return it for a `user`, `provider` or `redirect` with a NUL character instead of a store error.

## [0.44.0] - 2026-12-12

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

- Breaking: `OAuthStateService` gains clock and secret RNG type parameters with `with_clock` and `with_secret_rng`; states and expiry come from them. Token generation takes a `SecretRng`. See `docs/migrations/clock-and-rng-ports.md`.

## [0.42.0] - 2026-12-11

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

## [0.37.0] - 2026-12-03

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

- Breaking: `IntegrationConnector::fetch_page`, `CredentialProbe::probe` and the `OAuthStateStore` methods return `impl Future + Send`. `ConnectorFuture`, `CredentialProbeFuture` and `OAuthStateFuture` are removed. A registry that mixes connector types holds the new `Arc<dyn DynIntegrationConnector<Record = R>>`, which every connector implements. `OAuthStateService<S>::new` takes `Arc<S>`. New alias `ConnectorPageResult<T>`. See `docs/migrations/generic-ports.md`.

## [0.33.0] - 2026-11-28

## [0.32.0] - 2026-11-27

## [0.31.0] - 2026-11-26

## [0.30.6] - 2026-11-26

## [0.30.5] - 2026-11-26

## [0.30.4] - 2026-11-25

## [0.30.3] - 2026-11-24

## [0.30.2] - 2026-11-24

## [0.30.1] - 2026-11-24

## [0.30.0] - 2026-11-23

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

## [0.28.0] - 2026-11-17

- BREAKING: chrono is replaced by jiff 1.0. `ConnectionStatus` timestamps (`last_success_at`, `last_attempt_at`, `next_retry_at`), `ConnectionStatus::succeeded` and `failed`, `PendingOAuthFlow::expires_at` and the OAuth state store `now` and `purge_expired` arguments use `jiff::Timestamp`. See the type mapping in `cli/CHANGELOG.md`.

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

## [0.22.0] - 2026-11-11

## [0.21.0] - 2026-11-10

## [0.20.0] - 2026-11-10

## [0.19.2] - 2026-11-08

## [0.19.1] - 2026-11-08

## [0.19.0] - 2026-11-07

- Security: feature `oauth-state` adds `oauth_state::OAuthStateService` for provider-linking flows. `start` returns a 256-bit opaque `state`, an optional PKCE `S256` challenge and a browser binding for the `__Host-baukit-oauth` cookie (HttpOnly, Secure, SameSite=Lax). `complete` consumes the flow once within 10 minutes, checks the cookie hash in constant time and returns the user, provider and PKCE verifier. Failures are `Unknown`, `Expired`, `AlreadyUsed` and `BrowserMismatch`. Port `OAuthStateStore` with `InMemoryOAuthStateStore`, feature `postgres` adds `PostgresOAuthStateStore` and `OAUTH_STATE_MIGRATION_SQL`, feature `axum` adds the cookie helpers. Types that hold the state, binding or verifier redact `Debug`.

## [0.18.3] - 2026-11-07

## [0.18.2] - 2026-11-06

## [0.18.1] - 2026-11-05

## [0.18.0] - 2026-11-05

## [0.17.1] - 2026-11-03

## [0.17.0] - 2026-11-02

## [0.16.0] - 2026-11-02

## [0.15.0] - 2026-11-02

## [0.14.1] - 2026-11-01

## [0.14.0] - 2026-11-01

## [0.13.0] - 2026-10-31

## [0.12.2] - 2026-10-31

## [0.12.1] - 2026-10-31

## [0.12.0] - 2026-10-30

## [0.11.3] - 2026-10-28

## [0.11.2] - 2026-10-28

## [0.11.1] - 2026-10-24

## [0.11.0] - 2026-10-22

## [0.10.32] - 2026-10-21

## [0.10.31] - 2026-10-20

- Release the coordinated baukit 0.10.31 train.

## [0.10.30] - 2026-10-20

- Release the coordinated baukit 0.10.30 train.

## [0.10.29] - 2026-10-15

## [0.10.28] - 2026-10-14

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

## [0.10.12] - 2026-10-10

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

## [0.10.0] - 2026-10-08

## [0.9.0] - 2026-10-07

## [0.8.0] - 2026-10-07

## [0.7.4] - 2026-10-06

## [0.7.3] - 2026-10-05

## [0.7.2] - 2026-10-04

## [0.7.1] - 2026-10-04

## [0.7.0] - 2026-10-04

### Changed

- Use caret requirements for third-party Rust dependencies so products can take compatible
  updates. Keep Baukit crate versions exact.

## [0.6.0] - 2026-10-02

## [0.5.2] - 2026-09-30

## [0.5.1] - 2026-09-29

## [0.5.0] - 2026-09-28

### Changed

- Break: `ConnectionStatus` serializes camelCase field names: `last_success_at`,
  `last_attempt_at`, `last_error_code`, `next_retry_at`, and `failed_attempts` are now
  `lastSuccessAt`, `lastAttemptAt`, `lastErrorCode`, `nextRetryAt`, and `failedAttempts`.
  `ConnectionHealth` values stay snake_case. Stored JSON written by an older release no
  longer deserializes.

## [0.4.0] - 2026-09-12

## [0.3.0] - 2026-09-04

### Added

- Add the `CredentialProbe` port with a bounded, redacted external account ID
  and six provider-neutral failure outcomes that preserve `Retry-After`.

## [0.2.1] - 2026-09-03

## [0.2.0] - 2026-09-03

## [0.1.2] - 2026-09-01

## [0.1.1] - 2026-09-01

## [0.1.0] - 2026-08-25

### Added

- First public release of `baukit-integrations`.
