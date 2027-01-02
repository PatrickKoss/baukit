# Changelog

All notable changes to `baukit-credential-vault` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

### Added

- `RecordKey` generates and restores a random 32-byte AES-256 key for the records of one owner and builds a `CredentialCipher` with `RecordKey::VERSION`. The key has no `Debug` implementation and zeroizes its bytes on drop.

## [0.53.0] - 2026-12-29

### Fixed

- `CredentialVaultError::Storage` and the log lines of the PostgreSQL store show the SQLSTATE, table and constraint instead of the message of the database, which can hold values of a row.

## [0.52.0] - 2026-12-25

### Added

- `VersionedCredentialVault` with `load_version` and `replace_version`, which stores only while the row is the one that was read. `PostgresCredentialVault` implements it without a migration.
- Feature `test-support` has `MemoryCredentialVault` and `check_versioned_vault_conformance` for adapters of your own.

### Changed

- One call of a `SealedRows` or a `KeyChangeLog` may take 2 minutes. After that the step rolls back, and the next pass starts at the first batch. Keep the batches small enough.

### Fixed

- A key rotation ends its step when PostgreSQL gives no answer for 35 seconds, and tries again with the next pass. Before, a dropped connection stopped the rotation until the process restarted, and `KeyRotation::start` could hang.

## [0.51.4] - 2026-12-23

### Fixed

- `PostgresKeyRingStore` waits at most 5 seconds for the answer to a read of the keys and then closes the connection. Before, a connection that the network dropped could keep its place in the pool until the process restarted, and every other read of the ring waited for it. The steps of a rotation have no such limit yet.
- A rotation pass stops right after a `KeyChangeLog` or `SealedRows::count_by_version` that ended the step, also with `COMMIT` or `ROLLBACK` as SQL text. Before, it could log a change that did not happen, or delete a data key without the lock of the ring. A custom `KeyRingStep` whose transaction can end early overrides the new method `KeyRingStep::require_open(hook)`, where `hook: &'static str` names the product call for a log. A key change that the product committed itself stays, and the next pass goes on from it.
- A rotation pass fails when the `KeyChangeLog` or `SealedRows` of the product returned `Ok` after a failed database statement. Before, PostgreSQL rolled the step back unnoticed, so a hidden error in the log made the pass repeat the same key change forever, and one in `reseal` made it count rows that it had not resealed.

### Added

- `PostgresCredentialVault::store_in` stores in the caller's transaction, and `erase_owner_credentials` belongs in the product erasure. A refresh job stores through `PostgresErasureStore::begin_guarded_write` with the time taken before it loaded the credential. It never calls `load` or `store` while that transaction is open, because both take a second connection.
- The docs of the migration constant show the owner foreign key with `ON DELETE CASCADE` that a product adds in its own migration.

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

## [0.46.0] - 2026-12-14

## [0.45.0] - 2026-12-13

### Changed

- Breaking: `CredentialVault::load` takes `owner_id` before `scope_id`, like `store` and `delete`, and returns
  `NotFound` for a scope of another owner. `docs/migrations/managed-data-keys.md` has the steps for callers and
  adapters.

### Added

- `CredentialCipher::seal_record_for` and `open_record_for` bind a record to its owner as well, and
  `RingKeys::seal_again_for` seals such a record again. `PostgresCredentialVault` uses them, so a row whose
  `owner_id` was changed in the table fails as `DecryptionFailed`. To move a credential to another owner, store it
  again. `seal_record`, `open_record` and their records did not change.
- The `managed-keys` feature keeps the data keys of a ring in PostgreSQL, wrapped by a root key, and
  rotates them without a deploy. `ManagedKeys` seals and opens rows, `KeyRotation` is the loop, and
  `SealedRows` and `KeyChangeLog` are the ports a product implements. The reference migration creates
  `baukit_key_rings` and `baukit_data_keys`.
- `PostgresCredentialVault` stores credentials under managed keys. `0002_baukit_credentials.sql` creates its
  table.
- `ManagedKeys::lookup_keys_on` reads the whole ring on the connection of a lookup by keyed hash. It fails when a
  key that rows may name does not open.
- `baukit_key_rings.root_key_since` holds the time at which the current root key first wrapped the ring, and
  `data_key_root_key_age_seconds` exports its age.
- The `test-support` feature adds `MemoryKeyRingStore`, `MemorySealedRows` and `MemoryKeyChangeLog`.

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

## [0.37.0] - 2026-12-03

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

- Zero registration uses `increment(0)` and runs on every construction, with no process-wide guard. A test recorder installed after the first construction now sees the zero series too.

- Add `credential_vault_operations_total{op,outcome}` and a span per cipher operation. Every `CredentialCipher::parse` registers the series at zero.

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

- Breaking: `CredentialVault` is `Send + Sync + 'static`, and `store`, `load` and `delete` return `impl Future + Send`. `VaultFuture` is removed and the trait is no longer dyn compatible, so hold a vault as a generic `V: CredentialVault`. See `docs/migrations/generic-ports.md`.

## [0.33.0] - 2026-11-28

- `CredentialVaultConfig` derives `Serialize` for the `baukit-config` default layer. The keyring is `#[serde(skip_serializing)]`.

## [0.32.0] - 2026-11-27

## [0.31.0] - 2026-11-26

### Added

- `CredentialCipher::seal_record` and `open_record` with `SealedCredentials` (format v2). The AAD binds a per-seal record id and the full field list, so dropping, adding or swapping a field from an earlier seal fails. `encrypt` and `decrypt` are unchanged and still read existing rows. `baukit-auth` and `baukit-suite` now write only v2 records; their v1 rows still open through `decrypt`. See [docs/migrations/boundary-hardening.md](../../../docs/migrations/boundary-hardening.md).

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

- Use aws-lc-rs for cryptographic operations instead of a second ring dependency. Keep the supported algorithms and wire formats.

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

- First public release of `baukit-credential-vault`.
