# ADR 0041: PostgreSQL and Redis logins are separate from the URL and open connections survive a rotation

## Status
Accepted, 2026-12-12.

## Context
The login to PostgreSQL and to the rate-limit Redis was part of a URL that the process read once at
startup. An operator that issues a password or a client certificate writes it into its own Secret keys
and not into a URL, so someone had to assemble and reseal the URL by hand.

A pool also keeps its connect options. Even with a fresh secret in memory, new connections would log in
with the old password. Closing every connection at a rotation would fail the requests that use them.

## Decision
- `database.credentials.method` selects `url` (the default), `password` or `client_certificate`, the
  variants of `DatabaseCredentials`. `rate_limit.redis_credentials.method` selects the same three for
  `RedisCredentials`. With the last two, a login in the URL fails validation. All values are `LiveSecret`
  ([ADR 0039](0039-secret-reload.md)).
- `baukit_ops::refresh_credentials` runs as the supervised loop `database_credentials`. It checks the
  values every 5 seconds and gives the pool new connect options when they changed. New connections use
  the new login. Open ones keep theirs until `max_lifetime` closes them. The job listener's
  `database.listen_url` uses the same credentials.
- A certificate and its key come from one reload. When the pair does not work, the pool keeps the old
  options and logs one warning.
- The rate-limit store checks its credentials and its CA file every 5 seconds. It opens a connection with
  the new login first and then switches. Commands in flight finish on the old connection, and no command
  is sent twice. If the new login fails, the old connection stays. This works with a direct URL and with
  Sentinel.
- A Redis client certificate needs a TLS URL, and its common name must match the configured user name.
- Both report a certificate's lifetime in `credential_issued_timestamp_seconds` and
  `credential_expiry_timestamp_seconds`.

The URL stays the default, because it works with every host. Moving the login out is a choice for each
environment. The `redis` crate has its own stream of credentials. baukit does not use it, because it
covers direct connections only and needs a boxed stream.

## Enforced by
- `pool_follows_a_rotated_url`, `pool_follows_a_rotated_password`,
  `pool_follows_a_rotated_client_certificate` and `job_listener_reconnects_with_the_rotated_password` in
  `rust/crates/baukit-ops/tests/postgres_credentials.rs`, against a real PostgreSQL. Gate step
  `rust-tests`, as for the next two.
- `a_changed_password_replaces_the_connection_without_a_failed_decision`,
  `a_failover_logs_in_to_the_new_master_with_the_current_password` and
  `a_rotated_acl_password_fails_no_decision` in `rust/crates/baukit-ratelimit/tests/redis_reload.rs`.
- `only_url_credentials_accept_a_login_in_the_url` in `rust/crates/baukit-config/src/tests/database.rs`
  and `rate_limit.rs`.
- `every_long_running_process_connects_with_the_refreshing_pool` in `cli/tests/wiring_snapshots.rs`. Gate
  step `cli-tests`.
- `a_rotated_database_password_works_without_a_restart` in
  `templates/backend/backend/tests/database_credentials.rs` runs in the generated fixtures.
- `baukit check security` requires `sslmode=verify-full` in the database URLs it can read. It cannot
  read a URL in an encrypted Secret, and nothing else checks one.

## Consequences
A rotation fails no request while the server accepts the old login until the old connections are gone.
For PostgreSQL that is `max_lifetime`, 30 minutes by default. For Redis, keep both passwords in the ACL
until every pod has switched.

SQLx defaults to `sslmode=prefer`, which does not check the server's certificate. The
[backend guide](../guide/backend.md#log-in-to-postgresql) tells products to set `verify-full` with a CA
file. The URL names that file, and the pool reads it again only when the URL or the login changes.

## History
- 2026-12-12: accepted. Until then both logins were part of a URL that a process read once at startup.
