# Changelog

All notable changes to `baukit-config` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

## [0.53.0] - 2026-12-29

## [0.52.0] - 2026-12-25

- Breaking: `ConfigLoader::allow_outside_local` for `database.url`, `database.listen_url` or
  `rate_limit.redis_url` no longer lifts "must be set outside local". It allows only an address on this host.
  A process that relied on the default localhost address must set the URL.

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

### Fixed

- `EnvironmentKeys::check` no longer fails at random for a configuration with a `HashMap` of two or more
  entries.
- `EnvironmentKeys::check` no longer says at random that a registered list of objects does not reach its
  setting.

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

## [0.46.0] - 2026-12-14

- Breaking for code that builds a `BaukitConfig` literal: it has `unknown_keys`, which names the environment
  variables and secret files under the prefix that no field reads. Set it to `UnknownKeys::default()`.
  `ConfigLoader::read_elsewhere(path, reason)` declares a key that other code reads, and
  `UnknownKeys::reject` turns the names into an error.
- `ConfigLoader::requires_database` and `requires_redis` stop a process outside local that has no address
  of the service.
- `CHECK_CONFIG_FLAG` is the flag that makes a process binary load its configuration and exit.
- Breaking: outside local, loading fails when `database.url`, `database.listen_url` or
  `rate_limit.redis_url` points at this host, or when the `database` section has no `url`. Allow a proxy
  beside the process with `ConfigLoader::allow_outside_local(path, reason)`. See
  [the migration guide](../../../docs/migrations/startup-configuration-checks.md).
- `test_support::effective_config` lists, for staging and production, only the empty sections that change
  something else than in local.

## [0.45.0] - 2026-12-13

### Added

- The `test-support` feature adds `effective_config`, which renders the configuration of every
  environment for a snapshot, and `EnvironmentKeys`, which checks that every key loads from its
  environment variable. Both show secrets as `[redacted]`.
- `LiveSecret` is a configuration field that follows its file in the secrets directory.
  `ConfigLoader::load_reloadable` returns the configuration and a `SecretReloader`, whose `poll`
  publishes all changed values in one step and keeps the old ones when a file is broken.
- `LiveSecretGroup` reads secrets that belong together, such as a username and its password, from one
  reload.
- `ConfigLoader::secrets_dir` sets the secrets directory without the environment variable.
- `DatabaseConfig::credentials` sets the database login apart from the URL, as a username and password
  or as a username and client certificate. Validation refuses a URL that then also carries a login.
- `RateLimitConfig::redis_ca_file` names the CA file for a Redis TLS URL.
- `RateLimitConfig::redis_credentials` logs in to Redis with a user and password or with a client
  certificate that are kept apart from the URL.

### Changed

- Breaking: a product setting whose name starts with `allow_` stops the process when it is true in
  testing, staging or production. Register it with `ConfigLoader::allow_outside_local(path, reason)` where the
  product needs it there.
- Breaking: `DatabaseConfig::url` and `listen_url` are `LiveSecret`, so they can reload. Validation
  also refuses a value that is not a URL. See
  [the upgrade notes](../../../docs/migrations/README.md#upgrading-044-to-045).
- Breaking: `RateLimitConfig::redis_url` is a `LiveSecret`. Configuration files and variables do not
  change, except that a blank value stops the process even when both scopes are disabled. Leave the
  key out instead.
- Breaking: `OpsConfig::admin_token` is an `Option<LiveSecret>`. An empty or blank token stops the
  process at startup. Before, it loaded and refused every request.
- The loader reads a mounted Kubernetes volume through one version of it, so startup cannot mix files
  of two versions.

## [0.44.0] - 2026-12-12

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

## [0.42.0] - 2026-12-11

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

- `ConfigLoader::load` reads credentials from files. When `<PREFIX>_SECRETS_DIR` names a directory, each file called like an environment variable (`<PREFIX>__DATABASE__URL`) sets that key. The files override the local file, and real environment variables override them.

## [0.37.0] - 2026-12-03

- `OpsConfig::admin_token`, unset by default, holds the bearer token for operator routes on the operations listener such as `PUT /ops/log-level`.

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

- Breaking: `DatabaseConfig` gains `listen_url: Option<Secret<String>>`, a direct PostgreSQL URL for `LISTEN` when `url` goes through a transaction-mode pooler. `DatabaseConfig::listener_config()` returns the settings for that one-connection pool and falls back to `url`. Struct literals need `listen_url` or `..DatabaseConfig::default()`.
- Environment keys reach product fields with a mixed-case serde rename. config-rs lowercases environment keys, so `MYAPP__CLIENT__APIKEY` used to miss a field renamed to `apiKey`. `load` now maps each lowercased key back to the spelling in the default layer. A field the default layer never writes (`skip_serializing`) still cannot be set this way. Breaking: two product keys that differ only by case fail with `LoadError::ProductDefaults`.
- Breaking: `load::<T>()` fails with `LoadError::ProductDefaults` when `T::default()` serializes the same key twice, which a derived `Serialize` does when a `#[serde(flatten)]` section repeats a field of its parent. The error names the key path, such as `auth.claim`. Before, the last key won and a flattened baukit default could replace the product's default without a word.
- `RateLimitScopeConfig` and `RateLimitFailMode` derive `Serialize`, so product config sections that embed them work with `load::<T>()` without a custom `serialize_with`. `period` serializes as whole seconds, the unit it is read in, and a default with a fraction of a second fails `load` with `LoadError::ProductDefaults` instead of becoming 0.

## [0.33.0] - 2026-11-28

- Breaking: `ConfigLoader::load::<T>()` requires `T: Serialize` and layers the serialized `T::default()` under the local file and the environment. Setting one key of a nested section no longer resets the section's other fields to the section type's `Default`; they keep the product's defaults. Mark secret fields `#[serde(skip_serializing)]`. `None` values and standard-section keys are left out of the default layer.
- New `LoadError::ProductDefaults` when `T::default()` fails to serialize.

## [0.32.0] - 2026-11-27

- Breaking: `shutdown.drain_timeout` defaults to 35 seconds instead of 30, so the default 30 second request timeout plus the 3 second telemetry flush reserve fits `baukit_runtime::DrainBudget`.
- New `startup` section with `budget` (seconds, default 60, must be non-zero): how long a process waits for PostgreSQL, Redis and the identity provider at startup. `startup` is now a reserved top-level key.
- Breaking: `DatabaseConfig` gains `statement_timeout` (29 s), `lock_timeout` (5 s), `idle_in_transaction_session_timeout` (60 s), `max_lifetime` (30 min) and `idle_timeout` (10 min), all in integer seconds. Validation rejects a `statement_timeout` that is not below `http.request_timeout`. `DatabaseConfig` moved to its own module and is still re-exported at the crate root.

## [0.31.0] - 2026-11-26

### Changed

- Breaking: `rate_limit.trusted_proxy_hops` defaults to `0`, so `X-Forwarded-For` is ignored until you set the number of proxies in front of the service. New `rate_limit.ipv6_prefix_len` (default 64, 1 to 128). Validation fails outside `local` when both the identity and IP scopes are disabled. See `docs/migrations/rate-limit-client-ip-and-buckets.md`.

## [0.30.6] - 2026-11-26

## [0.30.5] - 2026-11-26

## [0.30.4] - 2026-11-25

## [0.30.3] - 2026-11-24

## [0.30.2] - 2026-11-24

## [0.30.1] - 2026-11-24

## [0.30.0] - 2026-11-23

## [0.29.0] - 2026-11-23

## [0.28.8] - 2026-11-22

## [0.28.7] - 2026-11-22

## [0.28.6] - 2026-11-22

- `RateLimitConfig` gains `redis_key_namespace` (`<PREFIX>__RATE_LIMIT__REDIS_KEY_NAMESPACE`), empty by default. A non-empty value must end with `:` and contain no whitespace or Redis glob characters (`* ? [ ]`); `validate_redis_key_namespace` holds the rule.

## [0.28.5] - 2026-11-22

## [0.28.4] - 2026-11-19

## [0.28.3] - 2026-11-19

## [0.28.2] - 2026-11-18

## [0.28.1] - 2026-11-18

## [0.28.0] - 2026-11-17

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

- `http.hsts_max_age` (`<PREFIX>__HTTP__HSTS_MAX_AGE`, seconds). Omitted, it is off in `local` and `DEFAULT_HSTS_MAX_AGE` (one year) in every other environment; `0` turns it off. `HttpConfig` moved to its own module and is re-exported unchanged.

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

## [0.4.0] - 2026-09-12

## [0.3.0] - 2026-09-04

## [0.2.1] - 2026-09-03

## [0.2.0] - 2026-09-03

## [0.1.2] - 2026-09-01

## [0.1.1] - 2026-09-01

## [0.1.0] - 2026-08-25

### Added

- First public release of `baukit-config`.
