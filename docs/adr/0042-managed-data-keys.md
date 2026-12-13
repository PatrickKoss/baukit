# ADR 0042: Data keys live in PostgreSQL, rotate in the application and are wrapped by one root key

## Status
Accepted, 2026-12-12.

## Context
[ADR 0018](0018-credential-vault-records.md) seals stored secrets with a keyring. That keyring was part of the
configuration, so a rotation meant a new key by hand, a deploy, a run that sealed the old rows again and a
second deploy that dropped the old key. Nobody did that on a schedule. Each kind of secret had a keyring of its
own, and the keyed hashes of the erasure fences had one more secret.

Rotation in the running application has its own risks. An instance can write with a key that another one just
deleted, or read a row with a key that it does not know yet.

## Decision
- The data keys of a ring live in `baukit_data_keys`, wrapped with AES-256-GCM by one root key from the
  configuration. Each environment has its own root key, and all rings of a service share it.
- `KeyRotation` runs as a supervised loop in every instance. Each step locks the ring's row in
  `baukit_key_rings`, decides from what the tables hold, and commits alone. A crash needs no cleanup.
- A new key is made after 90 days, becomes active 5 minutes later and seals every older row again in batches.
  The old key goes after 24 hours, and only when no row uses it. `POST /admin/keys/rotate` starts this early.
- Each sealed row names its key through a foreign key `ON DELETE RESTRICT`, so PostgreSQL refuses to delete a
  key in use. A reader that does not know a key reads the key table.
- The root key has a previous value. When only that one opens a data key, the loop wraps the key again with the
  current root key and sets `root_key_since` of the ring in the same transaction. No row changes.
- `KeyRingStore` and `KeyRingStep` are the ports, with PostgreSQL and an in-memory fake behind them.
  `KeyChangeLog` writes the audit entry of each change in the same transaction.

The ring `erasure_hashes` holds the keys that hash erased subjects and idempotency keys. It differs in these
points:

- It rotates only on request. A hash cannot be made again without its subject, and a fence does not hold it, so
  an old key stays for as long as a fence or an operation names it.
- A lookup hashes under every key of the ring. A missing key would look like a missing fence and let an erased
  account return. So a lookup reads the ring from the database in its own transaction and never trusts the cache,
  and a key that does not open is an error.
- It exports no key age and no delay, because an old key there is normal. The alerts on keys that do not open and
  on the root key's age cover it.
- The old configured secret is not imported. It is an HMAC secret of any length and a managed key has 32 bytes.
  An import would also keep a secret alive that was in a configuration file. The migration refuses to run while
  fences or operations from before exist.

A key service such as Vault Transit or a cloud KMS would keep the root key out of the process. It would also be
one more service that each product needs to start, and the platform has none. The root key sits behind `RootKey`,
so a later ADR can move it. Keeping the keyring in SOPS and letting a job rotate it was rejected, because the
job would need the private age key and write access to Git.

## Enforced by
- The TLA+ model [KeyRotation](../../models/KeyRotation/README.md). It checks that every stored row has its key
  and that every instance can open it. Gate step `models`.
- `memory_store_matches_postgres_on_generated_streams` in
  `rust/crates/baukit-credential-vault/tests/adapter_vs_fake.rs` holds the fake and PostgreSQL equal. Gate step
  `rust-tests`, as for the next three.
- `the_foreign_key_names_itself_when_a_stale_writer_meets_a_deleted_key`,
  `a_delete_waits_for_a_paused_writer_and_leaves_its_key` and
  `a_dump_from_before_a_root_key_change_needs_the_old_root_key` in `managed_keys_postgres.rs` of the same crate.
- `the_age_of_the_root_key_starts_again_only_when_another_root_key_wraps_the_ring` and
  `a_key_that_no_root_key_opens_stops_the_pass_and_makes_no_new_key` in `managed_keys.rs` of the same crate.
- `every_reader_finds_a_fence_under_a_key_its_instance_never_saw` and
  `a_key_goes_only_after_the_last_fence_and_operation_that_name_it` in
  `rust/crates/baukit-erasure/tests/key_rotation.rs`.
- The alerts `BaukitDataKeyTooOld`, `BaukitDataKeyRotationStuck`, `BaukitDataKeyUnopenable` and
  `BaukitRootKeyTooOld`.
- Nothing checks that two environments have different root keys.

## Consequences
Data keys rotate without a deploy, and a product has one secret to keep for all of them. The holder of the root
key and of a database copy reads everything that the rings seal. Losing the root key loses the same data. The
[runbook](../runbooks/app/root-key.md) covers the change, a leak, a restore and a loss.

A backup opens only with a root key of its time, so a replaced root key stays until the last backup from before
the change has expired. Rows of releases before the managed keys do not open, see the
[migration page](../migrations/managed-data-keys.md).

## History
- 2026-12-12: accepted. It amends [ADR 0018](0018-credential-vault-records.md), whose keyrings came from the
  configuration.
