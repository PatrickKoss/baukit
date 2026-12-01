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
  || field count (4 bytes) || (name length (1 byte) || name)* || this field's name
```

Store `record_id` next to the fields. Dropping, adding or renaming a field, or
pasting a field from an earlier seal, fails as `DecryptionFailed`. Swapping in
a whole older record is a rollback only the storage layer can refuse. Records
written by `encrypt` keep decrypting with `decrypt`.

Plaintext lives in `CredentialSecrets`, which zeroizes every value on drop and
implements neither `Debug` nor `Display`. Parsed key material is zeroized when
the cipher's last clone drops.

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
   and store it again. The cipher writes version 2 on the way back out, and the
   row's `key_version` column moves with it. Products with few rows can do this
   lazily by re-storing on the next successful provider refresh; products that
   want a hard cutover run a one-off job.

3. **Retire the old key.** Once no row reports `key_version = 1`, drop it from
   the ring:

   ```text
   ORDERS__CREDENTIAL_VAULT__KEYRING=2:<new key>
   ```

Check step 3 against the data before you do it. A row still on the retired
version decrypts to `DecryptionFailed` afterwards, and the plaintext is not
recoverable without the removed key. Keep the retired key in your secret
manager's history until the backfill is confirmed complete.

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
        // cipher.encrypt(scope_id, secrets), then upsert the encrypted
        // fields joined against a scope this owner_id owns.
        let _ = (owner_id, scope_id, secrets);
        Ok(())
    }

    async fn load(&self, scope_id: Uuid) -> Result<CredentialSecrets, CredentialVaultError> {
        let _ = scope_id;
        Err(CredentialVaultError::NotFound)
    }

    async fn delete(&self, owner_id: Uuid, scope_id: Uuid) -> Result<(), CredentialVaultError> {
        let _ = (owner_id, scope_id);
        Ok(())
    }
}
```

Store the ciphertext, the nonce, and the `key_version` per field. `store` and
`delete` take `owner_id` so the adapter can enforce ownership inside the same
statement rather than trusting a prior read.

Never log a `CredentialSecrets` value, a decrypted field, or the keyring. See
[integration reliability](../../../docs/platform/integration-reliability.md)
for the surrounding rules on provider credentials.

## Metrics

Every `CredentialCipher` operation counts once in
`credential_vault_operations_total{op,outcome}`, with `op` one of `encrypt`,
`decrypt`, `seal` and `open`, and runs in a `credential_vault {op}` span. A
failure logs at `warn` with `op` and `outcome`. Scope ids, field names and
values never reach a label or a log field. Call
`baukit_credential_vault::describe_metrics()` at startup to register the
families at zero.
