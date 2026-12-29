# baukit-credential-vault

`baukit-credential-vault` encrypts credentials a service holds on someone
else's behalf: OAuth access and refresh tokens, provider API keys, webhook
signing secrets. It supplies a versioned AES-256-GCM keyring read from
configuration, per-field envelope encryption, and key rotation that needs no
data migration.

The storage adapter stays in the product. Table shape, ownership joins, and
soft-delete rules are product decisions, so the crate ships only the
`CredentialVault` port and the cipher that an adapter uses on the way in and
out of that table.

## Encryption model

Every secret field is sealed on its own, with a fresh random 12-byte nonce and
associated data built from three parts:

```text
scope_id (16 bytes) || key_version (4 bytes, big endian) || field name (UTF-8)
```

Binding all three means a ciphertext copied out of one row cannot be pasted
into another scope's row, moved from `refresh_token` into `access_token`, or
replayed under a different key version. Every one of those attempts fails as
`CredentialVaultError::DecryptionFailed`, the same error a wrong key or a
flipped bit produces. The variant carries no detail, so a decryption failure
cannot become an oracle in a log line.

`encrypt` seals each field on its own, so `decrypt` accepts any non-empty
subset of fields and cannot detect an older ciphertext for the same scope,
field and key version. When a record must open whole, use `seal_record` and
`open_record`. Their associated data adds a random per-seal `record_id` and the
sorted list of every field name:

```text
"baukit-credential-vault/record/v2\0" || scope_id || key_version || record_id
  || field count (4 bytes) || (name length (1 byte) || name)*
  || name length (1 byte) || this field's name
```

Store `record_id` next to the fields. Dropping, adding or renaming a field, or
pasting a field from an earlier seal, fails as `DecryptionFailed`. Swapping in
a whole older record is a rollback only the storage layer can refuse. Records
written by `encrypt` keep decrypting with `decrypt`.

`seal_record` does not know whose record it is. Someone with write access to
the database can set the owner column of a row to their own id and then load
the credential through the API. `seal_record_for` and `open_record_for` take the
owner and put it in front of the scope, under their own label:

```text
"baukit-credential-vault/record/v2-owned\0" || owner_id || scope_id || ...
```

Both ids are always 16 bytes, so each pair of owner and scope gives different
associated data. A record opens only for the owner it was sealed for. To move a
credential to another owner, load it for the old owner, delete it and store it
for the new one. An UPDATE of the owner column makes it unreadable.

Plaintext lives in `CredentialSecrets`, which zeroizes every value on drop and
implements neither `Debug` nor `Display`. Parsed key material is zeroized when
the cipher's last clone drops.

`RecordKey` generates or restores a random 32-byte AES-256 key for the records
of one owner and builds a `CredentialCipher` with `RecordKey::VERSION`. It does
not implement `Debug` and zeroizes its bytes on drop.

## Keyring format

One environment value holds the whole ring as comma-separated
`version:base64key` entries:

```text
2:bqZ0…=,1:8fA1…=
```

- `version` is a positive `i32` and must be unique in the ring.
- The key is standard base64 (with padding) of exactly 32 random bytes.
- Whitespace around entries and around the colon is ignored.
- **The highest version is the write key.** Order in the string does not
  matter. Every listed version stays readable.

Generate a key with:

```bash
openssl rand -base64 32
```

An empty value means the product runs without a vault. `CredentialVaultConfig`
then reports `is_enabled() == false` and `cipher()` returns `None` rather than
an error, so a deployment that stores no third-party credentials needs no
keyring at all.

## Configuration

Nest `CredentialVaultConfig` in the product configuration that
`baukit_config::BaukitConfig` flattens:

```rust
use baukit_config::{Validate, ValidationErrors};
use baukit_credential_vault::CredentialVaultConfig;
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct ProductConfig {
    credential_vault: CredentialVaultConfig,
}

impl Validate for ProductConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
        self.credential_vault.validate()
    }
}
```

`ConfigLoader::load` needs `Serialize` on the product config. The keyring is
`#[serde(skip_serializing)]`, so it never enters the default layer.

The environment override then follows the standard application-prefixed form:

```text
ORDERS__CREDENTIAL_VAULT__KEYRING=2:bqZ0…=,1:8fA1…=
```

`CredentialVaultConfig::validate` rejects a malformed ring at startup, so a
typo in the secret fails the process instead of surfacing later as a
decryption error on live traffic.

## Rotation

Rotation is two deploys and a backfill in between. Nothing is re-encrypted
eagerly, and no window exists where stored ciphertext is unreadable.

1. **Add the new key.** Prepend a higher version to the ring and keep the old
   one:

   ```text
   ORDERS__CREDENTIAL_VAULT__KEYRING=2:<new key>,1:<old key>
   ```

   After this deploy, new writes use version 2 while version 1 rows keep
   decrypting.

2. **Re-encrypt the stored rows.** Load each credential set through the vault
   with the owner of its row and store it again. The cipher writes version 2 on
   the way back out, and the row's `key_version` column moves with it. Products
   with few rows can do this lazily by re-storing on the next successful provider
   refresh; products that want a hard cutover run a one-off job.

3. **Retire the old key.** Once no row reports `key_version = 1`, drop it from
   the ring:

   ```text
   ORDERS__CREDENTIAL_VAULT__KEYRING=2:<new key>
   ```

Check step 3 against the data before you do it. A row still on the retired
version decrypts to `DecryptionFailed` afterwards, and the plaintext is not
recoverable without the removed key. Keep the retired key in your secret
manager's history until the backfill is confirmed complete.

## Managed keys

The `managed-keys` feature replaces the keyring in the configuration by data keys in PostgreSQL, which
rotate without a deploy. `CredentialCipher::parse` and the keyring format above stay as they are.

A ring is a named set of data keys. A root key from the configuration wraps each of them with
AES-256-GCM, and the ring's name and the key's version are associated data, so a wrapped key does not open
in another place. One key is active and seals new rows. The older ones open old rows.

Every instance runs the loop of `KeyRotation`. The first one to lock the ring takes the next step:

| Step | When | What it does |
|---|---|---|
| prepare | the active key is 90 days old, or someone asked for a rotation | makes the next key |
| activate | 5 minutes later, so that every instance has read the key | the new key seals rows |
| reseal | after the activation | seals the rows of older keys again, 100 per transaction |
| delete | 24 hours after the activation, when no row uses the old key | removes it |

`RotationSchedule` changes these times. It rejects a wait before activation that is shorter than one
refresh. `rotate_after: None` is for a ring that rotates only on request.

### Set it up

1. Copy [`0001_baukit_data_keys.sql`](migrations/0001_baukit_data_keys.sql) into the product's migrations.
2. Give each table with sealed data a `ring` and a `key_version` column, an index on both, and this key:

   ```sql
   FOREIGN KEY (ring, key_version) REFERENCES baukit_data_keys (ring, version) ON DELETE RESTRICT
   ```

   It is required. Without it, a writer that pauses during a rotation can store a row whose key is gone.
   For the same reason, do not seal data outside the database with a managed key, such as a cookie or a
   queue message.
3. Implement `SealedRows` for the tables of the ring, with `PostgresKeyRingStep::count_rows` for the count
   and `RingKeys::seal_again` for each record. For records of `seal_record_for`, select the owner in the same
   query as the record and call `RingKeys::seal_again_for`. `PostgresCredentialVault` below already does.
   Implement `KeyChangeLog` for the audit entries. Both get the step, and
   `PostgresKeyRingStep::connection` is its transaction.
4. Call `KeyRotation::start` before the service seals anything. It makes the first key of an empty ring.
   Then run `KeyRotation::run` and `KeyRotation::run_refresh` as two tasks.

The documentation of the `managed` module has the code.

Seal and write with `ManagedKeys::store_row`, read and open with `ManagedKeys::open_row`. They read the key
table when the cached keys do not fit, and repeat the write or the read once the keys changed in between.
Code that looks a row up by a keyed hash cannot notice a missing key. It calls
`ManagedKeys::lookup_keys_on` with the connection of its transaction, after it took the lock that the
writers of the row take, and searches the hash under every version. `baukit-erasure` does.

`PostgresCredentialVault` is the `CredentialVault` port on managed keys. Copy
[`0002_baukit_credentials.sql`](migrations/0002_baukit_credentials.sql) after the first migration, and hand a
clone of the vault to `KeyRotation` as its rows. The first store of a scope makes its caller the owner, and
every later store, load and delete needs the same owner. It seals with `seal_record_for`, so a row whose
`owner_id` was changed in the table fails as `DecryptionFailed`. The rotation counts such a row as
unopenable and does not seal it again.

`ManagedKeys::request_rotation` rotates on demand. It answers `AlreadyRunning` and changes nothing while a
request waits or a new key waits for its activation.

`KeyChangeLog::record` gets each change before it commits. This crate does not write to an audit log itself,
because the product decides on the tenant and the actor of the entry.

### Replace the root key

Each root key is 32 random bytes in base64, as `openssl rand -base64 32` prints them, in its own secret
file. Both are `LiveSecret`s and the crate reads them on every use.

1. Copy the current root key into the setting of the previous one, and then write the new one, in one change
   of the Secret.
2. Wait until `data_key_state_changes_total{change="rewrapped"}` rose by the number of data keys. The next
   pass after the reload does that, without a restart.
3. Keep the old root key as the previous one until the last database backup from before the change has
   expired. A restored backup opens only with it.

`baukit_key_rings.root_key_since` holds the time at which the current root key first wrapped the ring. A new
data key does not change it. `data_key_root_key_age_seconds` exports the age, and `BaukitRootKeyTooOld` fires
after 365 days.

`baukit keys new` does the first step for a SOPS file.
[The runbook](../../../docs/runbooks/app/root-key.md) covers leaks, restores and a lost root key.

A data key that neither root key opens is an error. The loop then stops before any change and makes no new
key, and `data_key_unopenable_keys` is above zero.

[`docs/platform/telemetry-spec.md`](../../../docs/platform/telemetry-spec.md) lists the metrics. The alerts
`BaukitDataKeyTooOld`, `BaukitDataKeyRotationStuck` and `BaukitDataKeyUnopenable` have runbooks in
[`docs/runbooks/app/`](../../../docs/runbooks/app/). [`models/KeyRotation`](../../../models/KeyRotation/README.md)
proves the protocol on a small model and explains each transaction.

### Test it

With the `test-support` feature, `MemoryKeyRingStore` stands in for PostgreSQL. `KeyRotation::pass` takes
the time as an argument, so a test can run 90 days in a few calls.

## Implementing the port

```rust
use baukit_credential_vault::{
    CredentialSecrets, CredentialVault, CredentialVaultError,
};
use uuid::Uuid;

struct PostgresCredentialVault {
    // pool + CredentialCipher
}

impl CredentialVault for PostgresCredentialVault {
    async fn store(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
        secrets: &CredentialSecrets,
    ) -> Result<(), CredentialVaultError> {
        // cipher.seal_record_for(owner_id, scope_id, secrets), then upsert the
        // sealed fields joined against a scope this owner_id owns.
        let _ = (owner_id, scope_id, secrets);
        Ok(())
    }

    async fn load(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
    ) -> Result<CredentialSecrets, CredentialVaultError> {
        let _ = (owner_id, scope_id);
        Err(CredentialVaultError::NotFound)
    }

    async fn delete(&self, owner_id: Uuid, scope_id: Uuid) -> Result<(), CredentialVaultError> {
        let _ = (owner_id, scope_id);
        Ok(())
    }
}
```

Store the ciphertext and the nonce per field, and the `record_id` and the
`key_version` per record. Every method
takes `owner_id`. Put it into the WHERE clause, so that the statement itself
enforces ownership, and never compare it in Rust after the read. `load` returns
`NotFound` for a scope of another owner, the same as for a missing one.

Open the record with `open_record_for` and the `owner_id` of the call. The WHERE
clause stops a caller of the API, and the sealed owner stops a change of the
owner column in the database.

A job that loads credentials needs the owner too. Put `owner_id` into the job
payload next to the scope id.

### Replace only what you read

`store` overwrites whatever the scope holds. A token renewal must not, because
the owner may have disconnected or connected again since it read the tokens.
`VersionedCredentialVault` adds two methods for that. `load_version` returns the
secrets with a `CredentialVersion`, and `replace_version` stores only while the
row still has it. Otherwise it answers `Replacement::Stale` and changes nothing.
It never creates a row.

`PostgresCredentialVault` implements it with the `record_id` as the version, so
it needs no migration. On your own table, select the version with the row and put
it into the WHERE clause of the UPDATE. A row from before the version column has
the version `None`, which has to match only while it is still missing. Run
`check_versioned_vault_conformance` from the `test-support` feature against your
adapter.

A rotation that seals the row again also changes the version. After `Stale`, read
again and compare the tokens. `TokenRenewals` in
[`baukit-integrations`](../baukit-integrations/README.md#renew-access-tokens)
does this for provider tokens.

Never log a `CredentialSecrets` value, a decrypted field, or the keyring. See
[integration reliability](../../../docs/platform/integration-reliability.md)
for the surrounding rules on provider credentials.

## Metrics

Every `CredentialCipher` operation counts once in
`credential_vault_operations_total{op,outcome}`, with `op` one of `encrypt`,
`decrypt`, `seal` and `open`, and runs in a `credential_vault {op}` span. A
failure logs at `warn` with `op` and `outcome`. Scope ids, field names and
values never reach a label or a log field. The first `CredentialCipher::parse`
in a process registers every operation at zero.
