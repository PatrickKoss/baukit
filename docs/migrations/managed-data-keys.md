# Managed data keys

Baukit 0.45 moves the keys of stored secrets from the configuration into PostgreSQL. The
application rotates them every 90 days without a deploy. One root key in the configuration wraps them.
[Managed keys](../../rust/crates/baukit-credential-vault/README.md#managed-keys) explains the rotation.

It covers browser sessions (`baukit-auth`), link secrets and PKCE verifiers (`baukit-suite`), and
credentials (`PostgresCredentialVault` in `baukit-credential-vault`). The keys that hash erased subjects
and idempotency keys (`baukit-erasure`) move too, but they rotate only on request.

## No data carries over

The new code does not open rows from before. There is no data migration. Recreate
development and testing databases.

The migrations also run on a database with rows. They end every browser session, so users sign in again,
and they delete suite links and open link requests, so users link again.

## Erasure fences

A fence is the hash of an erased subject. It rejects sessions from before the erasure. The new keys are
random, and the old secret cannot become one of them, because it is an HMAC secret of any length and a
managed key has 32 bytes. Nothing can compute the new hash either, because a fence does not hold its
subject. An old fence would therefore stop blocking.

Migration `0005_erasure_hash_keys.sql` does not let that happen. It fails with
`erasure fences or operations were hashed with the configured secret` while `erasure_fences` or
`erasure_operations` holds a row. Nothing changes in that case. Then:

1. Let the open erasures finish. `SELECT count(*) FROM erasure_operations WHERE state <> 'completed'` must be
   0, or the identity provider keeps accounts that a user asked to delete.
2. Stop every instance of the old release. It takes other advisory locks than the new one and does not see
   the new fences, so the two must not run on one database. Under Flux this happens without you: once Flux
   applies the new runtime Secret, pods of the old release crash at start. For the same reason no pod can go
   back to the old image. Neither a Helm rollback nor a Flagger canary primary on the old image comes up
   again, so back up the database before the upgrade and roll forward if it fails.
3. Recreate the database. This removes the fences and the profiles together.
4. End the sessions that the fences rejected. Recreate the development realm, or replace the signing keys of
   the identity provider and sign every user out. A token from before would otherwise open a new, empty
   profile for an erased subject.
5. Apply the migrations and start the new release.

Do not empty the two tables to get past the migration. The erased subjects could then use their old
sessions again. A database with fences that you must keep cannot take this release.

## Settings

| Before | After |
|---|---|
| `auth.browser_session.credential_keys`, `<PREFIX>__AUTH__BROWSER_SESSION__CREDENTIAL_KEYS` | `data_keys.root_key`, `<PREFIX>__DATA_KEYS__ROOT_KEY` |
| the keyring your product passed to `SuiteSettings` | the same root key |
| the keyring your product used for stored credentials, such as `<PREFIX>__CREDENTIAL_VAULT__KEYRING` | the same root key |
| `auth.erasure_hash_key`, `<PREFIX>__AUTH__ERASURE_HASH_KEY` | the same root key |
| none | `data_keys.previous_root_key`, `<PREFIX>__DATA_KEYS__PREVIOUS_ROOT_KEY` |
| chart `browserSession.credentialKeysSecretRef` | chart `dataKeys.rootKeySecretRef` with `name`, `key` and `previousKey` |
| Secret `<app>-browser-session`, key `keys` | Secret `<app>-data-keys`, keys `current` and `previous` |

The root key is the output of `openssl rand -base64 32`, without a version in front. Give `previous` the
same value as `current`, so that a later change needs no restart. Use a different root key in each
environment.

Do not commit a root key, also not one for tests. gitleaks reports it as `generic-api-key` in `.env.example`,
compose files and scripts, and the step `secret-scan` fails. The one exception is the constant `LOCAL_ROOT_KEY` in
the generated `data_keys.rs`. It is public, and the generated code falls back
to it only as `local`.

- A stack that runs as `local` needs no root key. Leave the setting out.
- A stack that runs as `testing` gets a new key when a script starts it:
  `<PREFIX>__DATA_KEYS__ROOT_KEY=$(openssl rand -base64 32)`. When its database outlives the run, keep the key
  in a file that git ignores. Without it, nobody can open the rows.
- When a public test key is already in the history, remove it and allow that commit and file in
  `.gitleaks.toml`:

  ```toml
  [[allowlists]]
  description = "Public root key of the test stack, since removed"
  condition = "AND"
  commits = ["<full commit SHA>"]
  paths = ['''^\.env\.example$''']
  ```

  gitleaks refuses a file with both `[allowlist]` and `[[allowlists]]`. Change the template's `[allowlist]`
  to `[[allowlists]]` first.

Every process that owns a database pool needs the root key. In a generated product with sign-in these are
the API and the worker, also without a web app. They do not start without it, except in local
development.

The root key is as valuable as the old keyring. Without it, nobody can open the sealed rows. Keep a
replaced root key until the last database backup from before the change has expired. `baukit keys new` makes the
change later on, and [the runbook](../runbooks/app/root-key.md) has the steps.

`CredentialCipher::parse` and `CredentialVaultConfig` stay for services that use the library without
managed keys.

## Migrations

Add these under your next numbers, in this order, as `rust/migrations.toml` lists them:

| Crate | Files | Needed for |
|---|---|---|
| `baukit-credential-vault` | `0001_baukit_data_keys.sql` | everything below |
| `baukit-credential-vault` | `0002_baukit_credentials.sql` | `PostgresCredentialVault` |
| `baukit-auth` | `0004` to `0006` | browser sessions |
| `baukit-erasure` | `0005_erasure_hash_keys.sql` | erasure |
| `baukit-suite` | `008` to `012` | suite links |

The auth template ships the data keys and the session migrations as `0021` to `0024`, and the erasure
migration as `0025`. The index migrations of sessions and suite links run outside a transaction.

## Code

1. Copy `backend/crates/<app>-bin/src/data_keys.rs` from a product that `baukit new` renders with your
   name. `DataKeys::start` opens the ring, `DataKeys::spawn` runs the rotation and the cache refresh under
   the supervisor, and `DataKeys::mount_rotation` adds the operator route. Call the three in `api.rs`
   and `worker.rs`.
2. Enable `managed-keys` of `baukit-credential-vault` and `data-keys` of `baukit-ops`.
3. Pass the keys on:

   | Item | Before | After |
   |---|---|---|
   | `BrowserSessionConfig::new` | last argument `cipher` | no cipher |
   | `BrowserSessionState::discover` | `(config, http, pool, limiter)` | `(config, http, pool, keys, limiter)` |
   | `PostgresErasureStore::new` | `(pool, secret)?` | `(pool, erasure_hash_keys)` |
   | `PostgresErasureStore::subject_hash` | one hash | `subject_hashes`, one per key |
   | `PostgresErasureStore::with_retired_keys`, `rehash_subjects` | rotation by hand | gone, see [rotate early](#rotate-early) |
   | `SuiteSettings::new`, `SuiteSettings::with_catalog`, `SuiteConfig::validate_for` | `Option<CredentialCipher>` | `Option<ManagedKeys<_>>` |

   `subject_hashes` sorts by key version and does not say which hash is under the active key. The last one is
   not always it, because a rotation adds the next key before that key is active. Search with
   `subject_hash = ANY($1)`.

   When a subject erases again after a rotation, baukit deletes its fence under the old key and writes one under
   the active key. Do not reference `erasure_fences (subject_hash)` with a foreign key of your own.

4. A product with suite links or credentials runs one `KeyRotation` per ring, with `SuiteSecretRows` or
   the vault as its rows. Give each ring its own name and reuse the root key. `SUITE_SECRET_RING` of
   `baukit-suite` is the name for the suite ring. Keep another name that your rows already use.
5. Remove calls of `SuiteDeliveryService::reseal_legacy_secrets` and reads of `resealed_secrets` and
   `unreadable_secrets`. The rotation seals the rows of every older key again.

Each state change of a key writes one audit entry in the same transaction, with an action such as
`data_key_activated` and a target such as `browser_sessions:2`.

### Pass the owner to `CredentialVault::load`

This applies to every product that calls or implements `CredentialVault`, also without managed keys.

| Before | After |
|---|---|
| `load(scope_id)` | `load(owner_id, scope_id)` |

1. Pass the owner at every call. In a request it is the signed-in principal, never an id from the request. A
   job takes it from its payload, so add `owner_id` where the payload holds only the scope.
2. In your own adapter, add the owner to the WHERE clause, for example
   `WHERE owner_id = $1 AND scope_id = $2`. Do not load by scope and compare the owner in Rust.
3. Return `CredentialVaultError::NotFound` for a scope of another owner, the same as for a missing one.
4. If your tests use their own fake of the port, check the owner there too and return the same `NotFound`.
   A fake that ignores the owner hides a caller that passes the wrong one.
5. Add a test in which the owner loads the scope and a second owner gets `NotFound`.

Both arguments are `Uuid`, so the compiler does not notice when they are swapped. The load by the owner in
that test fails then.

### Seal credentials for their owner

`PostgresCredentialVault` seals each credential for its owner. A row whose `owner_id` was changed in the
table fails as `DecryptionFailed`, and the rotation does not repair it. If you move a credential to another
owner with an UPDATE, replace that by a load for the old owner, a delete and a store for the new one. Rows
that an unreleased build of this version wrote do not open, so recreate that database.

A product with its own table binds the owner itself. `seal_record` and `open_record` did not change, and your
rows keep opening with them.

1. Seal with `seal_record_for(owner_id, scope_id, secrets)` and open with `open_record_for(owner_id, record)`.
   The stored columns stay the same.
2. With managed keys, select the owner in the query of your `SealedRows::reseal` that reads and locks the
   record, and call `RingKeys::seal_again_for` with it. Put the owner and the old `record_id` into the WHERE
   clause of the UPDATE, so that it writes nothing when the row changed.
3. Recreate the database, or convert the old rows once. In one transaction, read a row with its owner
   `FOR UPDATE`, open it with `open_record` and store the result of `seal_record_for`. The conversion trusts
   the owner that the row has at that moment. Until it is done, code that also tries `open_record` still
   accepts an old row with a changed owner, so remove that attempt afterwards.
4. Add a test that changes the owner in the table and expects `DecryptionFailed` for the new owner.

## Rotate early

`POST /admin/keys/rotate` on the operations port starts a rotation before the 90 days are over. It needs
`ops.admin_token` and the body `{"ring":"browser_sessions"}`. See
[observability](../guide/observability.md). The new key seals rows 5 minutes later, and the old one is gone
24 hours after that, when no row uses it. The route records a `config_changed` audit entry with the key
`rotate_keys:<ring>` before it asks for the rotation.

The body `{"ring":"erasure_hashes"}` rotates the erasure hash keys. New fences use the new key 5 minutes
later. The old key stays for as long as a fence or an operation names it, which can be years. That is not
a fault, and no alert reports it.
