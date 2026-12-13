# ADR 0018: Stored secrets are sealed as credential vault v2 records

## Status
Accepted, 2026-11-27. Amended 2026-12-12.

## Context
Services keep OAuth tokens, provider keys, browser sessions and suite link secrets in PostgreSQL. Anyone with write access to the table could paste a ciphertext from one row into another, or drop a field, and the first format had no way to notice.

Field-by-field sealing binds a ciphertext to its scope, key version and field name, but it cannot tell whether a record opened whole or an older field was swapped in.

## Decision
`baukit-credential-vault` seals secrets with AES-256-GCM from a versioned keyring. The highest version writes and every listed version reads. `CredentialCipher::seal_record` and `open_record` bind each field to the scope, key version, a random per-seal `record_id` and the sorted list of all field names, under the `baukit-credential-vault/record/v2` label. Dropping, adding or renaming a field, or mixing fields from two seals, fails as `CredentialVaultError::DecryptionFailed`. `encrypt` and `decrypt` remain for v1 rows. See the [crate README](../../rust/crates/baukit-credential-vault/README.md).

`baukit-auth` browser sessions, `baukit-suite` link secrets and PKCE verifiers and the credentials of `PostgresCredentialVault` are v2 records under managed data keys. The keys live in PostgreSQL, wrapped by one root key, and rotate every 90 days. Each row stores `(ring, key_version)` with a foreign key `ON DELETE RESTRICT`, so PostgreSQL refuses to delete a key that a row uses, and refuses a row whose key is gone. `SealedRows` seals the rows of older keys again in batches. [ADR 0042](0042-managed-data-keys.md) decides how the keys are made, rotated and wrapped. `CredentialCipher::parse` remains for services that keep a keyring in their configuration.

## Enforced by
- `dropping_any_field_fails`, `substituting_a_field_from_an_earlier_seal_fails` and `truncating_below_the_tag_fails` in `rust/crates/baukit-credential-vault/src/record.rs`.
- `another_scope_fails`, `renamed_field_fails`, `another_key_version_fails` and `single_byte_change_fails` in `rust/crates/baukit-credential-vault/tests/properties.rs`.
- TLA+ model [KeyRotation](../../models/KeyRotation/README.md), and the tests with `rotation` in their name in `baukit-credential-vault`, `baukit-auth` and `baukit-suite`, which rotate a ring while requests write.
- `sealed_rows_reject_tampering` in `rust/crates/baukit-auth/src/browser_session/record_tests.rs` and `tampered_secrets_do_not_open_and_are_not_sealed_again` in `rust/crates/baukit-suite/src/record_tests.rs`. These need Docker and run with `--include-ignored`. Gate step `rust-tests`.
- Nothing stops product code from calling `encrypt` for new rows.

## Consequences
Products get tamper detection per record and key rotation with no deploy. They store the ring, the key version and the record id per sealed record, and one root key as a secret. Losing the root key loses every sealed record. Swapping in a whole older record is a rollback only the storage layer can refuse.

## History
- 2026-11-25, `880ea9b4`: `seal_record` and `open_record` added. Before, v1 sealed every field on its own.
- 2026-11-26, `96187ba4`: suite cleanup re-seals v1 link and request secrets.
- 2026-12-12: managed data keys replace the configured keyrings of sessions and suite links, and the v1 read paths are gone. [ADR 0042](0042-managed-data-keys.md) amends this one.
