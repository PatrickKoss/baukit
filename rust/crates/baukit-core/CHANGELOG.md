# Changelog

All notable changes to `baukit-core` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

## [0.53.0] - 2026-12-29

### Added

- `error_text::error_without_values` describes an error and its sources for a log. A database error appears with its SQLSTATE, table and constraint instead of its message, which can hold values of a row. `error_text::database_cause` returns only that part, and `error_text::database_error_without_values` takes a `sqlx::Error`. They recognize errors of sqlx with the feature `sqlx-postgres`. A refused login, a missing database and a missing right, table or column keep the message of PostgreSQL, which names no value.
- `error_text::into_sqlx_error` puts an error into a `sqlx::Error` and keeps its cause for the log, without values of a row.
- `error_text::sqlx_error_without_values` takes the values of a row out of the texts of a `sqlx::Error`. The variant, SQLSTATE, table, constraint and kind stay, so callers match on it as before.

### Changed

- `capture::scope` holds its future once instead of twice. It is a plain function that returns a future now, and calls to it stay the same.

## [0.52.0] - 2026-12-25

### Added

- `baukit_core::fake` holds two helpers for in-memory fakes that must match a PostgreSQL adapter: `FirstSeen`, a map that refuses a taken id instead of overwriting it, and `postgres_timestamp`, which cuts a timestamp to the microseconds a `timestamptz` column keeps.
- The trait `baukit_core::refusal::ExpectedRefusal` tells which errors of a type are expected refusals and which are faults. `baukit_trace::log_failure` reads it.

## [0.51.4] - 2026-12-23

### Added

- `savepoint::Savepoint`, with the feature `sqlx-postgres`: a savepoint that cannot end the transaction around it. When the savepoint of `Transaction::begin` in sqlx 0.9.1 fails or its future is dropped, sqlx also rolls back the caller's transaction, and later writes commit one by one.
- `savepoint::lend_transaction`, `take_back_transaction`, `require_lent_transaction` and `BEGIN_LENT`, with the same feature. They mark a transaction before other code gets it and return an error when that code hid a database error or ended the transaction, also with `COMMIT` or `ROLLBACK` as SQL text. Without the check, PostgreSQL rolls back and sqlx 0.9.1 reports a successful commit. What the other code committed stays stored.
- `savepoint::require_open_transaction` checks a transaction that nobody marked. It does not notice `COMMIT` or `ROLLBACK` as SQL text.

### Fixed

- After `take_back_transaction`, `require_lent_transaction` or `require_open_transaction` reported an ended transaction, the connection goes back to the pool without an open transaction, also when the other code began one as SQL text that sqlx does not count. The caller drops its transaction after such an error and writes nothing more on it.
- A decimal in JSON keeps its exact value when it is read. The crate turns on `float_roundtrip` of `serde_json`, and Cargo gives the feature to every crate of the same build, so a product needs no change of its own. Before, a shipped binary read about one in ten decimals with 16 or 17 digits one step off, for example `1.9841579999999999` as `1.984158`. Tests did not show it, because `baukit-test` turns the feature on. Values that were stored before stay as they are.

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

- `maintenance::PurgeBatch::findings` counts problems a purge found and cannot repair, such as a broken audit chain. Breaking for code that builds a `PurgeBatch` literal: add `findings: 0`. `PurgeBatch::of` stays as it is.

## [0.46.0] - 2026-12-14

- `maintenance::Purges` is a list of purges by table. Crates with expiring tables export one, and `baukit_ops::maintenance` runs them.
- `capture::CapturedClock` records each wall-clock reading of a captured request, and `CassetteHeader::clock` keeps them. Breaking for code that builds a `CassetteHeader`: add `clock`. Cassettes in format 1 without the field still load.

## [0.45.0] - 2026-12-13

- `limits::check_no_nul` and `limits::check_json_no_nul` reject U+0000, which PostgreSQL `text` and `jsonb` cannot store. Call them where client text enters the domain, so the client gets a validation error instead of a 503.

## [0.44.0] - 2026-12-12

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

- Release: 0.43.0 reached npm and GitHub but not crates.io. `cargo package` rejected the unpublished `baukit-twin-diff` tool for a path dependency without a version, so 0.43.1 is the first 0.43 release of every crate. The workspace requires `serde` 1.0.230, because crates.io yanked 1.0.229.

## [0.43.0] - 2026-12-11

- `clock::{Clock, SystemClock}`: one port for wall time (`now`) and monotonic time (`instant`).
- `rng::{Rng, SplitMixRng}` for jitter and backoff, and `rng::{SecretRng, OsSecretRng}` for tokens and secrets. `OsSecretRng` uses `getrandom`.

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

## [0.33.0] - 2026-11-28

## [0.32.0] - 2026-11-27

## [0.31.0] - 2026-11-26

### Fixed

- CSV export also neutralizes cells that start with the fullwidth `＝`, `＋`, `－` or `＠`, which spreadsheets treat as formula triggers.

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

- Add `ProcessKind::Agent` for a product binary that runs apart from its services, such as an in-cluster collector. Its `service.name` is `<product>-agent`.

## [0.10.25] - 2026-10-13

## [0.10.24] - 2026-10-13

## [0.10.23] - 2026-10-12

## [0.10.22] - 2026-10-12

## [0.10.21] - 2026-10-12

## [0.10.20] - 2026-10-12

### Added

- Add `check_range(measured, minimum, maximum)` with inclusive bounds, measurement accessors,
  and separate errors for inverted bounds and values outside a valid range. It uses `u64` to
  accept `Duration::as_secs()` on every target, including seconds above the 32-bit `usize` limit.
  Existing length and count helpers keep `usize`.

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

- Use aws-lc-rs for cryptographic operations instead of a second ring dependency. Keep the supported algorithms and wire formats.

## [0.7.2] - 2026-10-04

## [0.7.1] - 2026-10-04

## [0.7.0] - 2026-10-04

### Changed

- Update the UUID dependency baseline to 1.27. Keep Rust 1.95 as the MSRV.

- Use caret requirements for third-party Rust dependencies so products can take compatible
  updates. Keep Baukit crate versions exact.

## [0.6.0] - 2026-10-02

## [0.5.2] - 2026-09-30

### Added

- Add the optional `webhook-signature` feature and the `webhook_signature` module with
  `webhook_signing_input`, `sign_webhook_hmac_sha256`, `verify_webhook_hmac_sha256`,
  `WEBHOOK_SIGNATURE_VERSION`, and `WEBHOOK_SIGNATURE_PREFIX`. Senders and receivers now apply the
  `baukit-webhook-v1` signature at runtime instead of copying it from `baukit-test`. The feature
  adds `base64` and `ring`. `fixtures/webhooks/signature-v1.json` runs against it.
- Add a tie-breaker type parameter to `pagination::PageKey<T, K = Uuid>` and
  `Cursor::page_key_as::<T, K>()`. `Cursor::from_page_key` and `Page::from_rows` accept any
  `K: Display`, so a list ordered by a composite key such as `(source, target)` or by a non-UUID
  ID keeps the filter binding, version check, and size bound. `PageKey<T>` and
  `Cursor::page_key::<T>()` still mean a UUID tie-breaker, and the cursor wire format is
  unchanged.

### Changed

- `fixtures/media-grants/vectors-v1.json` gains an `absolute-form-target` case: a path carrying a
  scheme and host is `invalid_path`. The nginx verifier in `deploy/media-grants` now refuses a
  request whose request line has an absolute-form target (`GET http://host/path`).

## [0.5.1] - 2026-09-29

### Added

- Add `CsvOptions::with_all_cells_quoted`, which quotes every text and numeric cell and leaves
  empty cells unquoted, and `CsvOptions::with_null_marker`, which writes a marker such as `\N` for
  an empty cell and quotes text with the same content. Either keeps an empty cell apart from empty
  text, so a product's importer can read its own export back. `with_null_marker` panics on an empty
  marker or one holding a double quote, comma, CR, or LF. The shared vectors gain five cases.

## [0.5.0] - 2026-09-28

### Added

- Add the `export` module with `encode_csv`, `CsvCell`, `CsvOptions`, and `CsvEncodeError`. It
  writes RFC 4180 CSV with CRLF separators and prefixes an apostrophe to text cells that start like
  a spreadsheet formula; `CsvOptions::without_formula_neutralization` turns that off and
  `CsvOptions::with_byte_order_mark` adds U+FEFF. `CsvCell::Numeric` holds a JSON-grammar number
  that is written unchanged, so `-5` stays a number. The module uses only `std` and `thiserror`, so
  default dependencies are unchanged. It passes the same vectors as `@baukit/data-contracts/export`.
- Add the optional `pagination` feature and the `pagination` module with `Cursor`, `Page`,
  `PageKey`, `PageParams`, `PaginationError`, `DEFAULT_PAGE_LIMIT`, and `MAX_PAGE_LIMIT`, moved
  from `baukit-http` so domain crates can use them without Axum. The feature adds `base64`,
  `ring`, and `uuid`; the default build keeps its three dependencies.
- Add `pagination::MAX_CURSOR_BYTES` (4096). Breaking: `Cursor::decode` rejects longer input with
  `PaginationError::InvalidCursor` before decoding, and `Cursor::encode` returns the same error
  instead of issuing a longer cursor.
- Add the optional `media-grants` feature and the `media_grant` module with `MediaGrantKey`,
  `MediaGrantKeyRing`, `MediaGrant`, `MediaGrantRequest`, `VerifiedMediaGrant`,
  `MediaGrantKeyError`, `MediaGrantError`, `signing_input`, and `valid_media_path`. It signs and
  verifies HMAC-SHA256 playback grants with a current and an optional previous key, compares
  signatures in constant time, and redacts key material from `Debug`. The feature adds `base64`,
  `ring`, and `zeroize`. It passes `fixtures/media-grants/vectors-v1.json` together with the njs
  verifier in `deploy/media-grants`.

### Changed

- Break: `pagination::Page` serializes `next_cursor` as `nextCursor`.

## [0.4.0] - 2026-09-12

## [0.3.0] - 2026-09-04

### Added

- Add production measurements and checks for trimmed Unicode scalars, compact
  JSON UTF-8 bytes, byte slices, and collection slices.

## [0.2.1] - 2026-09-03

## [0.2.0] - 2026-09-03

## [0.1.2] - 2026-09-01

## [0.1.1] - 2026-09-01

## [0.1.0] - 2026-08-25

### Added

- First public release of `baukit-core`.
