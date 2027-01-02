# Erase user data and answer data subject requests

At the end of this page your product deletes a user's data on request, decides whether the
identity provider account goes too, answers machine-to-machine data subject requests with
signed receipts and keeps analytics behind consent. The page is for product developers who
ship a product with sign-in.

`baukit-erasure` handles self-service profile erasure and
the fence that keeps old sessions out. `baukit-data-subject` adds the data subject API and
DSSE receipts on top of it. The contracts define the wire behaviour. This page shows how
to put the pieces together.

## What the template already does

A product generated with `--auth` already uses `baukit-erasure`. The template wires:

- `identity_erasure` in `templates/backend/backend/crates/__app__-bin/src/lib.rs`, which
  builds a `PostgresErasureStore`, an `IdentityDeletionHandler` and an `ErasureService`
  with `IdentityRetention::Delete`. It picks `KeycloakAccountDeleter`,
  `ClerkAccountDeleter` or `WorkOsAccountDeleter` from the auth provider. The auth guide says
  [how to rotate their credentials](auth.md#authenticate-to-the-provider-and-rotate-the-credential).
- `register_identity_provider_readiness`, which runs `ErasureService::probe_identity_provider` every 15
  seconds. The `identity_provider` readiness check passes after the first success, and the
  `identity_provider_probe` diagnostic shows the last result.
- the request guard in `templates/backend/backend/crates/__app__-api/src/lib.rs`, which
  calls `reject_fenced_subject` and wraps the request in `with_write_fence`.
- migrations `0004_identity_erasure_jobs.sql`, `0005_identity_erasure.sql` and
  `0006_identity_erasure_reonboarding.sql` under `templates/backend/__auth__/backend/migrations/`.

The data subject API is not in any template. You add it by hand, as shown below.

## Choose an identity retention mode

`ErasureService::new` takes an explicit `IdentityRetention`. There is no default.

Pick `IdentityRetention::Retain` when several apps share one provider account, for example
a Clerk instance with satellite domains. The product rows, a completed receipt and the
subject fence commit in one transaction. No provider call runs. The account and its
sessions stay, the fence keeps old sessions out of this product, and the same `sub` can
sign in again later and get a fresh, empty profile.

Pick `IdentityRetention::Delete` when the account belongs to this product alone. It takes
four values:

- `deleter`, any `IdentityAccountDeleter` (an `Arc` of one, or an enum over the deleters for a provider picked at runtime, like the generated `IdentityDeleter`)
- `provider_id`, matching the registered `IdentityDeletionHandler`
- `inline_timeout`, the budget for one inline provider call after commit
- `max_attempts`, for the durable worker

The subject must pass `baukit_erasure::kernel::is_well_formed_subject`: not empty, not `.` or
`..`, at most 256 bytes and no control characters. `preflight`, `erase` and
`fence_as_operator_in_transaction` return `ErasureError::InvalidSubject` before they write
anything. Build composite subjects with a space, `|` or `#`, never a newline.

The service enqueues an `identity.account.delete` job (`IDENTITY_DELETE_JOB_TYPE`) in the
erasure transaction and tries the provider once after commit. The template uses 3 seconds
and 100 attempts. Keep the timeout short, because the call holds a job row lock and a pool
connection. Register `IdentityDeletionHandler` with a `WorkerRunner`, and alert on failed
operations. When the provider is unavailable, including an open `keycloak-admin` circuit, the
deleter returns `IdentityDeletionError::Unavailable` and the worker defers the job instead of
spending an attempt. [Run background jobs](jobs.md) covers the worker.

The decision table:

| Situation | Mode |
|---|---|
| One product per provider account | `Delete` |
| Several products share the account | `Retain` |
| The provider has no deleter in baukit | `Retain`, or implement `IdentityAccountDeleter` |

Retain-mode re-onboarding needs a verified `auth_time` claim that does not change on
refresh. Keycloak sends it. Clerk and WorkOS need a JWT template that adds it, or an
erased user stays fenced. The baukit-erasure README explains the clock rules.

## Guard every request

The fence works only when product code checks it:

- Call `reject_fenced_subject(store, subject, authenticated_at)` after authentication on
  ordinary requests. A fenced session gets 401 `profile_erased`.
- Profile creation calls `PostgresErasureStore::guard_subject` inside its insert
  transaction.
- Writes open with `PostgresErasureStore::begin_guarded_write`, or the request runs inside
  `with_write_fence(WriteFence::new(store, subject, authenticated_at), next)` and opens
  writes with `begin_fenced_write(&pool)`. Both hold the subject lock until commit.

Pass `principal.authenticated_at()` to all of them. The template's middleware is the
working example.

`begin_fenced_write` fails with `ErasureError::NoWriteFence` when neither `with_write_fence` nor
`with_system_writes` is open around it. A route then answers 500 and the log says
`fenced write outside a write fence`. There are two usual causes:

- **The route is mounted outside the session layers.** Mount it inside `account_layers`.
- **The request handed the write to `tokio::spawn`.** The new task has no scope. Open
  `with_write_fence` in that task.

Jobs, seeds and repository tests write without an account session. Wrap them in
`baukit_erasure::with_system_writes(future)`, and give a `WorkerRunner`
`baukit_erasure::SystemWrites::new(handler)`. Never wrap a session route in it, because the route
then writes for an erased account. Inside `with_write_fence` it changes nothing.

### Which baukit writes check the fence

These writes open with `begin_fenced_write` themselves. Inside `with_write_fence`, one that
starts after the erasure stores nothing. The routes of `PostgresSuite::router` need the scope too:
the middleware that inserts `SuiteUser` opens `with_write_fence` for that request.

| Write | Answer after the erasure |
|---|---|
| `PostgresConsentStore::record` | 401 `profile_erased` |
| suite link, exchange and revoke | 404. The next request gets 401 `profile_erased` from the fence |
| `PostgresEntitlementCache` in a read | the read returns the entitlements it pulled and stores no new row |
| API token and client grant stores with `FeedAuditEvents` | the store's error has `ErasureError::ProfileErased` as a source, and the template's routes answer 401 `profile_erased` |

A route of your own that calls such a store asks `baukit_erasure::is_profile_erased(&error)` before
it maps the error, and answers with `ErasureError::ProfileErased.into()`. Otherwise the client gets
503 and tries again.

They open a transaction of their own and hold the subject lock until it commits. Do not call the
consent store or the suite services while a fenced write of the same request is open. The second
write would wait for the first one until `lock_timeout`. It logs the warning
`a fenced write waits for another open fenced write of the same request` before it waits. Commit
your own write first. The entitlement cache never waits: if the lock is taken, it updates an
existing row and creates none.

The consent, suite and entitlement tables have to be reachable through the pool of the
`PostgresErasureStore` in the scope, because the write runs on a connection of that pool.

Entitlement events arrive without a request, so they have no scope. Build the cache with
`PostgresEntitlementCache::new(pool, erasures)`. A product without sign-in has no erasure store and
uses `PostgresEntitlementCache::without_accounts(pool)`. An event for a subject that
was ever erased then creates no row and counts as handled. The suite subject has to be the
erased subject or one that `ProductErasure::further_subjects` returns.

Your own `PlatformEventHandler` has no scope either. Write its rows about people through
`EventWriteGuard`. It skips an erased person until that person has an account again. See
[Rows about people in your own handler](../platform/platform-receiver.md#rows-about-people-in-your-own-handler).

### Jobs and refreshes

`TokenRenewals` from `baukit-integrations` needs no fence. It only replaces the credentials that it
read, so it never writes a row for an erased owner or over a new connection. See
[Renew the access token](integrations.md#renew-the-access-token). The rest of this section is for a
job that stores something itself.

A job has no request either. Give it the time it was created as its login time. Then an erasure
after that moment refuses its writes, also when the user has come back since:

```rust,ignore
let started = Timestamp::now();

let secrets = vault.load(owner_id, scope_id).await?;
reject_fenced_subject(&erasures, subject, Some(started)).await?;

let fresh = provider.refresh(&secrets).await?;

vault_keys.active_keys().await?;
let mut write = erasures.begin_guarded_write(subject, Some(started)).await?;
vault.store_in(&mut write, owner_id, scope_id, &fresh).await?;
write.commit().await?;
```

Check the fence after the load. When it passes, the credentials are from before any erasure, so
the job never spends a refresh token that the user stored after coming back. The guarded write
refuses the result when an erasure ran during the provider call.

Take `started` before the job loads the old credentials, and pass the same value both times. With
`Timestamp::now()` in the second call, a refresh that ends after the erasure would look like a
login after it. `started` comes from the host and the time of the erasure from the database, so
keep both clocks in sync. A durable job passes the `created_at` it was enqueued with.

Never call `vault.load` or `vault.store` while a guarded write is open. They take a second
connection from the pool, and as many parallel jobs as the pool has connections would then wait
for each other. `store_in` writes on the connection of the transaction. `active_keys` loads the
vault's keys before it opens, so that `store_in` needs no second connection either.

`PostgresCredentialVault::store` opens its own transaction and does not check the fence.

### Tables that need a foreign key

Some stores do not know the subject, so they cannot check the fence. In your own
migration, add a foreign key to your owner table with `ON DELETE CASCADE`. The Rust docs of each
migration constant, such as `CREDENTIALS_MIGRATION_SQL`, say when it is needed:

| Table | Without the key |
|---|---|
| `baukit_credentials` | the credentials stay unless `ProductErasure` calls `erase_owner_credentials`, and a late `store` writes them again |
| `baukit_token_renewals` | the row of a renewal stays unless `ProductErasure` calls `erase_owner_renewals`. A renewal that starts during the erasure deletes its row itself, unless the process is killed first |
| `push_devices`, `push_pending_receipts`, `push_delivery_claims` | a registration or a send that ends after the erasure leaves a row with a device token or a claim |
| `api_tokens` | a token created by a late request stays in the table |
| `client_grants` | the grants of connected OAuth clients stay unless `ProductErasure` calls `erase_owner_client_grants`, and the first request of a client that ends after the erasure writes a row again |
| `credential_usage` | the daily counts of writes and spending stay unless `ProductErasure` calls `erase_owner_credential_usage` |
| `spend_holds` | the units and IDs of paid operations stay unless `ProductErasure` calls `erase_owner_spend_holds` |
| `pending_actions` | the actions that wait for the user stay, with the payload of an open one, unless `ProductErasure` calls `erase_owner_pending_actions` |
| `baukit_idempotency_receipts` | the answer of a write that ends after the erasure stays until its retention ends |

A generated backend has the key for `api_tokens`, `client_grants`, `credential_usage`, `spend_holds` and `pending_actions`, on `user_identities (user_id)`. With
the key, the late insert fails because the owner is gone. For API tokens you can also call
`insert_api_token` on the connection of a `begin_fenced_write` transaction. Claim an idempotency key the
same way. Its receipts have a text owner, so a key to a table with another type needs a generated column. The
[baukit-http README](../../rust/crates/baukit-http/README.md#keep-receipts-in-postgresql) has the SQL.
Delete the receipts in `ProductErasure` with `erase_owner_idempotency_receipts`.

`oauth_states` has no owner key, because its `user_id` is text that the product chooses. A row
that a request starts just before the erasure can outlive it until `expires_at`, 10 minutes by
default. The maintenance run then deletes it. Until then it holds the user id, the provider, the
redirect, the PKCE verifier and hashes of the state and the cookie. To remove it with the account,
run `DELETE FROM oauth_states WHERE user_id = $1` in `ProductErasure`. A callback that completes
after the erasure has to store its tokens in a guarded write, as above.

### What stays after the erasure

`baukit_auth_erased_sessions` is no leftover. When `ProductErasure` calls `erase_profile_browser_sessions`, the
erasure writes one row there for each session cookie that a browser of the account may still send. The next
refresh of that browser then answers `profile_erased`, and the app there deletes its local data. A row holds a
random cookie id, a random id of its sign-in, SHA-256 of the random cookie secret and an expiry. It holds no
subject, user id, token or address.

The expiry is the earlier one of the idle end and the absolute end of the session. A sign-out in that browser, or
the next sign-in there, deletes the row at once. Otherwise the purge `baukit_auth_erased_sessions` in
`baukit_auth::purges` deletes it after the expiry, so run it with the other
[maintenance purges](../migrations/maintenance-purges.md).

### What `ProductErasure` covers

`ProductErasure` is the product's callback. `ErasureService::erase` calls it in the
erasure's unit of work to delete the owned rows. On PostgreSQL that is a `PgUnitOfWork`,
and `work.connection()` is the erasure transaction. The contract's deletion inventory lists
what it must cover, and other crates' tables belong in it. For push, see
[Send push and local notifications](push-and-notifications.md).

The service works on an `ErasureStore`. `PostgresErasureStore` is the default, and
`MemoryErasureStore` (feature `test-support`) runs the same erasure without a database. The
template's `backend/tests/profile_erasure.rs` runs one set of assertions on both. Add your
tables to its `seed` and `rows` and to both `ProductErasure` implementations.

`backend/tests/subject_erasure.rs` catches a table you forgot. `baukit_test::assert_subject_erased` erases a
seeded account and then searches every text, uuid and json column of every table for its subject and user id,
also inside longer values. It names the table, the column and the number of rows. A table whose rows must stay has
`erasure = { exempt = "reason" }` in `data-inventory.toml`. `baukit check security` requires the call. To move an
existing product to the port, see
[the migration guide](../migrations/erasure-store-port.md).

The store hashes subjects and idempotency keys with the managed keys of the ring
`erasure_hashes`. Build `ErasureHashKeys` with the root key and start its rotation before
the first request. It rotates only on request, with `POST /admin/keys/rotate`. An old key
stays until no fence and no operation names it. See
[the crate README](../../rust/crates/baukit-erasure/README.md#hash-keys).

## Erase on the client

`@baukit/data-contracts` exports `eraseProductProfile`. It runs the `beforeServerErase`
hooks, then `eraseServerProfile`, then `eraseLocalPartition` and finally `signOut`. A
confirmed server failure stops before local deletion. A timeout does not count as a
failure, because the server may have committed. The client supplies the idempotency key.
After a `profile_erased` response, shared SSO clients force a fresh login. The auth-web and
auth-native adapters do that with `clearSession({ reason: 'profile_erased', erased })`. `erased` names the
refused profile and account, so the device erases only that partition, also after an app restart. See
[local data ownership](../platform/local-data-ownership-contract.md).

A phone app that shares or picks files also has copies in its cache folder. Delete them with
[`createExpoSharedFiles`](../../typescript/packages/data-contracts/README.md#copies-of-shared-and-picked-files).

## Mount the data subject API

`baukit-data-subject` serves these routes:

- `GET /.well-known/baukit/data-subject` from `discovery_routes`, public
- `POST /api/v1/data-subject/erasures` and `GET /api/v1/data-subject/erasures/{operationId}`
  from `authenticated_routes`
- the three `/api/v1/data-subject/exports` routes, only when the config has an export product

The steps:

1. Implement `DataSubjectProduct` against your tables. `resolve` maps normalized
   identifiers to internal subject IDs. `erase` deletes the owned records on the supplied
   connection and does not commit.
2. Build an `ErasureService` with the same `ErasureHashKeys` the self-service erasure uses.
3. Build a `DataSubjectConfig` with `DataSubjectConfig::new(service, allowed_client_ids,
   identifier_types, signer, hash_key, erasure)`. Load the `ReceiptSigner` with
   `from_pkcs8_pem` or `from_pkcs8_der` from secret configuration.
4. Build a `PostgresDataSubjectStore`, put `authenticated_routes` behind
   `establish_principal` and merge `discovery_routes` outside it.
5. Run a `WorkerRunner` with `DataSubjectHandler`. In delete mode, also register
   `IdentityDeletionHandler`.
6. Merge `baukit_data_subject::purges(pool)` into the [maintenance run](jobs.md#one-run-for-every-purge).

The full `mount` function is a compiled doctest in the "Mounting the erasure server"
section of `rust/crates/baukit-data-subject/README.md`. Copy it from there.

Callers are machine clients. Their tokens need the `data-subject.erase` scope, or
`data-subject.export` for exports, and a client ID in the allowed set. Set
`PrincipalClaimMapping::client_id_claim` for your provider's client claim. API tokens
cannot call these routes. Mount the routes inside the product's rate limiter like any other
route.

In retain mode the job signs the receipt in the erasure transaction. In delete mode the
operation stays pending until every linked identity deletion completes, then a
`data-subject.finalize` job signs it. `identity_deletion_timeout` bounds that wait. It
defaults to 24 hours.

To add exports, implement `DataSubjectExportProduct` on the same adapter and call
`DataSubjectConfig::with_export` before building the store. The README's "Enabling exports"
section has the code.

## Verify a receipt

Callers verify receipts against discovery from the trusted service. From
`rust/crates/baukit-data-subject/README.md` (doctest):

```rust
use baukit_data_subject::{DiscoveryDocument, DsseEnvelope, ReceiptPayload, ReceiptVerifier};

fn verify(discovery_json: &[u8], envelope_json: &[u8])
    -> Result<ReceiptPayload, Box<dyn std::error::Error>>
{
    let discovery: DiscoveryDocument = serde_json::from_slice(discovery_json)?;
    let envelope: DsseEnvelope = serde_json::from_slice(envelope_json)?;
    let verifier = ReceiptVerifier::from_discovery(&discovery)?;
    Ok(verifier.verify(&envelope)?)
}
```

Then match the service, operation ID, kind and subject reference against the request you
sent. The fixtures in `fixtures/data-subject/v1/` include signatures made with OpenSSL.

## Apply the migrations in order

Migrations from several crates touch each other's tables. `rust/migrations.toml` records
the order, and `scripts/check-migrations.py` fails when a crate comes before one it names
in `after`. For privacy, the order is:

1. `baukit-jobs`, `0001` to `0004`. `0001_erasure.sql` adds a trigger on `job_outbox`.
2. `baukit-erasure`, `0001_erasure.sql` (`POSTGRES_MIGRATION_SQL`) and
   `0002_erasure_reonboarding.sql` (`POSTGRES_REONBOARDING_MIGRATION_SQL`) to
   `0009_erasure_subject_keys.sql` (`POSTGRES_SUBJECT_KEYS_MIGRATION_SQL`).
   `0005_erasure_hash_keys.sql` (`POSTGRES_HASH_KEYS_MIGRATION_SQL`) references the
   tables of `baukit-credential-vault`'s `0001_baukit_data_keys.sql`, so that comes first.
   The last `UPDATE` in `0007` marks pending operations without a pending or running job as failed. Leave it out if your
   product creates the job later than the operation.
3. `baukit-data-subject`, `0001_data_subject.sql` (`POSTGRES_MIGRATION_SQL`),
   `0002_data_subject_exports.sql` (`POSTGRES_EXPORTS_MIGRATION_SQL`),
   `0004_data_subject_expired_attempt.sql` (`POSTGRES_EXPIRED_ATTEMPT_MIGRATION_SQL`) and
   `0005_data_subject_cancelled_job.sql` (`POSTGRES_CANCELLED_JOB_MIGRATION_SQL`). `0001` adds a
   trigger to `job_outbox` and references `erasure_operations`. Apply all four files even for an
   erasure-only product.

`baukit-erasure` lists `baukit-jobs` and `baukit-credential-vault` under `after`, and
`baukit-data-subject` lists `baukit-jobs`. Apply
`baukit-erasure` before `baukit-data-subject`, because the data subject SQL references
the erasure tables. Grant the application role access to `data_subject_operations` and
`data_subject_export_parts`. A role with column privileges also needs
`GRANT UPDATE (erased_at) ON erasure_fences`.

## Gate analytics on consent

`@baukit/analytics-core` starts with consent `unknown` and drops events until the product
calls `setConsent('granted')`. `setConsent('denied')` discards every unsent command and
calls the transport's `clearPending`. Identity uses the internal user UUID, never the
provider subject or email. The analytics privacy contract lists the forbidden properties
and the scrubber rules. When a user erases their profile, delete their person and events
in the analytics provider as part of the product's deletion runbook.

Products with sign-in use `AccountConsent` from
[`@baukit/api-runtime/consent`](../../typescript/packages/api-runtime/README.md#account-consent).
It stores the account's choice through `PUT /me/consents/analytics` and applies choices made on
other devices. The web and mobile templates wire it in `src/consent.ts`.

## Audit log

`baukit-audit` records sign-ins, role changes, API token creation and revocation, exports, erasures, admin actions,
config changes and reads of `confidential-prototype` data (see [Compliance](compliance.md#prototype-data-and-tisax))
in hash chains per tenant, one for consents, one for sales and one for the rest. SQL of your own on these tables
compares `tenant_id` with three keys: the tenant, the tenant followed by `#consent`, and the tenant followed by
`#billing`. Call `baukit_audit::append_in_transaction` inside the transaction that makes the change, so the entry and
the change commit together. Entries carry a pseudonymous subject UUID from `AuditLog::pseudonym`, never the account
id, an email address, a token, an IP address or a user agent.

Erasure keeps the entries and deletes the pseudonym mapping with `AuditLog::forget_subject`. The
chain still verifies, and the entries no longer point at a person. Run it in the same erasure job
that deletes the profile.

Retention runs per data class. Security, privacy and administration entries stay 400 days by default. A consent entry
stays while the consent is active and 3 years after it ends. A billing entry stays 10 years after the end of its
calendar year. An erasure keeps both and deletes their link to the account. Have a tax adviser confirm the periods
before you sell. Expired payloads are redacted, and the expired start of each chain is deleted behind an anchor, so
what remains still verifies. Consents and sales have chains of their own, so they do not keep the entries of old
sign-ins. The daily [maintenance run](jobs.md#one-run-for-every-purge) verifies every chain first and applies
retention second. A break raises `BaukitAuditChainBroken`, or fails the maintenance CronJob of a product without a
worker. Follow the [audit chain runbook](../runbooks/app/audit-chain-broken.md).

`data-inventory.toml` in a product with sign-in classifies the three audit tables.
`baukit_audit_subjects.external_id` is the account subject, so it is personal data, and erasure
deletes its row through the `ErasureService` wired with `ProductAuditEvents`. The entries keep only
pseudonym UUIDs and stay, exempt from erasure and export.

The crate README documents the canonical encoding and the database triggers.

## Activity feed

A user reads what happened in the own account at `GET /me/activity`. The feed is a profile of behaviour, so only the
user's own session may read it, and no API token, agent or MCP tool. It holds action codes, times and ids, but no
content. When an agent had to ask first, the entry says that the user approved or rejected the action and has its
id. The names of tokens and objects are looked up when the feed is read. With `via=session` the user sees
only what they did without a token or an agent. An action of support shows as "support" without the person.

Entries go after 400 days. Call `TransactionalActivityLog::forget_in` for the account in `ProductErasure`, which
deletes the feed with all entries. The backend template does all of this, writes the changes of items in their
transaction, and puts the feed into `GET /me/export`. In the feed of someone else, an erased member then reads as a former member.
The [baukit-data-subject README](../../rust/crates/baukit-data-subject/README.md#activity) shows how to mount the
route.

## Entries in the audit archive

A product can move old entries of the audit log and the activity feed to an S3 bucket. [Archive old audit
entries](audit-archive.md) says how to set it up. The bucket changes where an entry lies. It does not change how long you may
keep it, and the entry is as personal in S3 as it was in PostgreSQL.

| Entries | In PostgreSQL | In total |
|---|---|---|
| security, privacy, administration | about 3 months | 400 days, or what `RetentionPolicy` says |
| consent | about 3 months | while the consent is active and 3 years after it ends |
| billing, with two stores | about 3 months | 10 years after the end of the calendar year |
| billing, with one store | the whole time | 10 years after the end of the calendar year |
| activity feed | about 3 months | 400 days |

A person whose feed is archived can ask for the entries of up to 400 days, when
[the product offers it](audit-archive.md#let-users-ask-for-archived-activity), and gets them in the app as the same list as on
the page Activity, where the result stays for 7 days.

Three things add to the total:

- An archived object holds the entries of up to 7 days and goes when its last entry has expired. So an entry can stay
  up to 7 days longer.
- In a chain, the time, the type and the pseudonym of an entry stay until everything before it in the chain has
  expired. An active consent keeps these fields of the consents after it. Their payload goes on time.
- In a bucket with versions, a deleted object stays until your lifecycle rule removes the old version. Add those days.

### What an erasure does there

`AuditLog::forget_subject` deletes the link between the account and its pseudonym. The archived audit entries stay until they
expire and no longer lead to the account.

`TransactionalActivityLog::forget_in` deletes the feed and with it the key that opens its archived entries. The sealed bytes stay
in the bucket until their object expires, and the database can no longer open them. The erasure needs no call to the bucket.

Backups of the database still hold that key, and the link to the pseudonym, until the backups expire. The deployment
templates keep backups for 30 days (`retentionPolicy` in `backing/postgres-dedicated/postgres.yaml`). Whoever
has such a backup, the root key and the bucket can read the archived feed until then. Name that time in the text for your
users, for example: "We delete your account at once. Backups expire after 30 days." After a restore,
repeat every erasure that was confirmed since the backup.

### What the record of processing needs

`baukit compliance render` builds the [record of processing](compliance.md) from `data-inventory.toml`. With an archive, change it
in three places:

1. Add the bucket as a recipient. `baukit check data-inventory` fails without the entry once the backend depends on
   `baukit-archive-s3`. Use the role `own-infrastructure` for a bucket that you run yourself.

   ```toml
   [egress.audit-archive]
   recipient = "Example Cloud"
   role = "subprocessor"
   purpose = "keep old audit and activity entries"
   location = "EU"
   data = ["pseudonymous"]
   callers = ["worker"]
   ```

2. Say in `retention` of `baukit_audit_entries`, and of `baukit_activity_entries` when you archive the feed, that entries move to
   the archive after about 3 months and when they leave it, with the additions above.
3. Classify the tables of the archive. The template has the five of the audit log. When you archive the activity feed, add
   `baukit_activity_feed_keys` and `baukit_activity_blocks` with the purpose `activity`. Both go with the feed.

## Reference

- [baukit-erasure README](../../rust/crates/baukit-erasure/README.md)
- [baukit-data-subject README](../../rust/crates/baukit-data-subject/README.md)
- [baukit-audit README](../../rust/crates/baukit-audit/README.md)
- [Product-profile erasure contract](../platform/product-profile-erasure-contract.md)
- [Data subject contract](../platform/data-subject-contract.md)
- [Analytics privacy contract](../platform/analytics-privacy-contract.md)
- [Local-data ownership contract](../platform/local-data-ownership-contract.md)
- [`@baukit/data-contracts` README](../../typescript/packages/data-contracts/README.md)
- [`@baukit/analytics-core` README](../../typescript/packages/analytics-core/README.md)
- [Data portability](data-portability.md): the export format and the switching process
- [Data subject test fixtures](../../fixtures/data-subject/v1/README.md)
- [Data subject client credentials migration guide](../migrations/data-subject-client-credentials.md)
- [Order SQL migrations](../migrations/authoring-sql-migrations.md)
- [ADR 0025: erasure and data subject requests](../adr/0025-erasure-and-data-subject-requests.md)
- [ADR 0021: job ownership keys for erasure](../adr/0021-job-ownership-keys-for-erasure.md)
- [ADR 0026: reference SQL migrations](../adr/0026-reference-sql-migrations.md)
