# baukit-audit

A tamper-evident audit log on PostgreSQL. Each tenant has hash chains of its own: every entry stores the
hash of the entry before it, so an edited, removed or reordered row no longer links up and the daily
verification reports it.

```rust
use baukit_audit::{AuditEvent, AuditLog as _, LoginMethod, Outcome, PostgresAuditLog, TenantId};

let log = PostgresAuditLog::new(pool);
let tenant = TenantId::new("tenant-a")?;
let subject = log.pseudonym(&tenant, &account_id).await?;
let event = AuditEvent::Login { subject, method: LoginMethod::Oidc, outcome: Outcome::Succeeded };
log.append(&tenant, &event, jiff::Timestamp::now()).await?;
```

`append_in_transaction` appends inside the caller's transaction, so the entry commits or rolls back
with the change it records.

## Events

`AuditEvent` is a typed enum, schema version 3 (`EVENT_VERSION`):

| Event | Data class |
|---|---|
| `login` | security |
| `api_token_created`, `api_token_revoked`, `client_grant_changed`, `confidential_read` | security |
| `data_exported`, `subject_erased` | privacy |
| `billing_changed` | billing |
| `consent_changed` | consent |
| `role_changed`, `admin_action`, `config_changed` | administration |

Events hold pseudonymous subject ids (`SubjectRef`), opaque ids (token id, request id) and codes.
A `Code` accepts only `a-z`, `0-9` and `._:-`, up to 64 bytes, so a name, an email address or a
token cannot go into a role, action or config key. There is no field for IP addresses or user
agents. A new field in an existing event bumps `EVENT_VERSION`. A new event type starts at the
current version, because no stored entry of that type exists yet.

An entry says in `event_version` which version wrote it, and entries of older versions still verify. Version 2
added `permissions` to `api_token_created` and `given_at` to `consent_changed`. In an entry of version 1 they
are `None`, and the payload digest leaves them out. Version 1 stored `consent_changed` in the privacy class.
Such an entry keeps that class and follows the retention of consent.

Version 3 added `ask_first` to `api_token_created` and `client_grant_changed`: the permissions for which the
credential has to ask the user before each use. In an older entry it is `None`, and the payload digest leaves
it out.

`client_grant_changed` records what an OAuth client may do for an account. Its `change` is `created`,
`changed`, `revoked` or `reconnected`, and `permissions` holds what the client may do after it. That is
nothing after a revoke.

`consent_changed` records a grant or a withdrawal. A withdrawal has the time the consent was given in
`given_at`, unless there was no consent before it.

`billing_changed` records that an account bought, renewed, changed, cancelled or got back the money for
something. The app that sells writes it, with the number of the invoice or the id of the purchase as
`reference`. The entry does not replace the invoice. A `BillingReference` takes letters, digits and `._:/#-`,
up to 128 bytes.

```rust,ignore
let sale = AuditAction::BillingChanged(ChangedBilling {
    account,
    change: BillingChange::Purchased,
    reference: &BillingReference::new("INV-2026-0042")?,
});
audit_events.record_in(&mut transaction, sale, now).await?;
```

Record it behind the erasure fence. After an erasure `record_in` would give the account a new pseudonym. A
refund that arrives after the erasure goes in with `append_in_transaction` and a new random `SubjectRef`.

## Three chains per tenant

A chain only shrinks from its start, so an entry that stays for years holds back every entry after it. The
entries that stay long have chains of their own:

| `AuditChain` | Entries | `tenant_id` in the tables |
|---|---|---|
| `Main` | security, privacy and administration | the tenant |
| `Consent` | consent, and a copy of `subject_erased` for an account that has consent entries | the tenant and `#consent` |
| `Billing` | billing | the tenant and `#billing` |

`append` picks the chain from the data class. Verification, retention, `tenants` and the maintenance job take
the tenant and cover all three. `entries` and `head` read one chain, so they ask for it. A tenant has one
pseudonym per account for all chains.

An SQL query of your own on these tables that compares `tenant_id` with the tenant sees the main chain only.
Read `tenant_id IN ($1, $1 || '#consent', $1 || '#billing')` for all of them.

A `TenantId` has at most 120 bytes and does not end with `#consent` or `#billing`.

A consent entry of version 1 lies in the main chain. It stays there and still holds back the entries after it
until it goes.

An erasure of an account with consent entries appends to the consent chain and to the main chain, in one
transaction. The entry in the main chain goes after 400 days, and the consent chain still knows when the
consents ended.

### Lock order

A transaction that writes to more than one chain does so in the order billing, consent, main. Each append locks
the head of its chain until the transaction ends, so two transactions with different orders can block each
other. PostgreSQL then ends one with 40P01. Rows of the product come before the first append, and the subject
lock of an erasure comes before those: subject lock, rows such as client grants, then the heads.
`withdraw_and_erase_consents` followed by `subject_erased` keeps the order. Record a sale before both.

## Pseudonymous subjects and erasure

`AuditLog::pseudonym` maps an account id to a random UUID in `baukit_audit_subjects` and reuses it on
later calls. Entries store only the UUID. `AuditLog::forget_subject` deletes the mapping, and erasure
calls it. The entries stay and the chain still verifies, but nothing in the log links them to the
person any more. A later `pseudonym` call for the same account id returns a new UUID.

## Emitting from other crates

Crates that perform an audited action depend on the `AuditEvents` port, not on PostgreSQL. With
default features off, `baukit-audit` pulls in only jiff, serde, sha2, thiserror and uuid, so
baukit-auth, baukit-erasure and baukit-data-subject can depend on it without a cycle. Each takes an
`A: AuditEvents` type parameter that defaults to `NoAuditEvents` and a `with_audit_events` setter.

| Action | Emitter | When |
|---|---|---|
| `login` | `BrowserSessionState` (baukit-auth) | after the exchange commits the session |
| `api_token_created`, `api_token_revoked` | `ApiTokenService` (baukit-auth) | after the store write |
| `client_grant_changed` | `PostgresClientGrantStore` (baukit-auth) | in the transaction of the change |
| `subject_erased` | `ErasureService` (baukit-erasure) | in the receipt transaction |
| `data_exported` | data-subject export worker | in the result transaction, once per subject |
| `consent_changed` | `PostgresConsentStore` (baukit-data-subject) | in the transaction that appends the consent record |
| `consent_changed` | `withdraw_and_erase_consents` (baukit-data-subject) | in the erasure transaction, a withdrawal for each active consent |
| `billing_changed` | the app that sells | in the transaction that stores the sale |
| `config_changed` | `audited_log_level_router` (baukit-ops) | before `PUT /ops/log-level` changes the filter; a failed record leaves the filter and answers 503 |
| `config_changed` | `audited_rotate_keys_router` (baukit-ops) | before `POST /admin/keys/rotate` asks for a rotation, with the key `rotate_keys:<ring>`; a failed record requests nothing and answers 503 |

Every emitter names the account by its authentication subject, the key erasure forgets. API tokens
only know the owner id, so `ApiTokenService` resolves it through `ApiTokenAuditAccount`; the default
`OwnerIdIsSubject` is for products whose owner id is the subject. `ApiTokenVerifier` gives the principal
the same subject. Client grants do the same.

Crates that already hold a PostgreSQL transaction call `TransactionalAuditEvents::record_in` (the
`postgres` feature), so the entry commits or rolls back with the action. `PostgresAuditEvents`
implements both traits for one tenant. It resolves each account id to its pseudonym, and for
`subject_erased` it appends first and then forgets the pseudonym in the same transaction.
`RecordingAuditEvents` (the `test-support` feature) keeps actions in memory for tests.

## Confidential reads

Select a column classed `confidential-prototype` in `data-inventory.toml` as `Confidential<T>`
instead of `T`. The value has no getter. `reveal` writes a `confidential_read` entry with the actor,
table, record id and purpose, and only then returns the value:

```rust
let stored: Option<Confidential<String>> =
    sqlx::query_scalar("SELECT drawing FROM prototypes WHERE owner_id = $1 AND id = $2")
        .bind(owner)
        .bind(id)
        .fetch_optional(&pool)
        .await?;
let Some(drawing) = stored else { return Ok(None) };
let read = ConfidentialRead { actor: Some(owner), table: &table, record_id: id, purpose: &purpose };
drawing.reveal(&audit, read, Timestamp::now()).await.map(Some)
```

If the entry cannot be written, `reveal` returns the error and drops the value. Reveal outside the
transaction that loaded the value, so a rollback cannot remove the entry.

## Canonical encoding

All integers are big-endian. `lp(x)` is a `u32` byte length followed by the bytes.

The payload digest is SHA-256 over:

```text
lp("baukit-audit/payload/v1") lp(event_type)
then for each field, in the order of the table below:
  lp(name) 0x00                  when the field is absent
  lp(name) 0x01 lp(utf8 value)   when it is present
```

| Event | Fields |
|---|---|
| `login` | `subject`, `method`, `outcome` |
| `role_changed` | `actor`, `subject`, `role`, `change` |
| `api_token_created` | `actor`, `subject`, `token_id`, from version 2 `permissions`, from version 3 `ask_first` |
| `api_token_revoked` | `actor`, `subject`, `token_id` |
| `client_grant_changed` | `actor`, `subject`, `grant_id`, `change`, `permissions`, from version 3 `ask_first` |
| `data_exported`, `subject_erased` | `actor`, `subject`, `request_id` |
| `admin_action` | `actor`, `action`, `target` |
| `config_changed` | `actor`, `key` |
| `confidential_read` | `actor`, `table`, `record_id`, `purpose` |
| `consent_changed` | `subject`, `purpose`, `policy_version`, `change`, and `given_at` when the entry has it |
| `billing_changed` | `subject`, `change`, `reference` |

UUIDs are lowercase hyphenated text. `permissions` and `ask_first` are the sorted codes joined with a comma, and
empty text when there is none. `given_at` is the text in the JSON payload, RFC 3339 in UTC. `actor` is absent for the system and the subject
UUID otherwise. Enum values are their snake_case JSON names (`oidc`, `magic_link`, `succeeded`, `granted`,
`withdrawn`).

The entry bytes are:

```text
lp("baukit-audit/entry/v1") lp(chain key) u64(seq) i64(occurred_at, microseconds since 1970)
lp(data_class) lp(event_type) u32(event_version)
0x00, or 0x01 followed by the 16 subject UUID bytes
payload_digest (32 bytes)
```

and `hash = SHA-256(prev_hash || entry bytes)`. The chain key is what the column `tenant_id` holds, so an entry that
moves into another chain no longer matches its hash. The first entry of a chain has a `prev_hash` of 32 zero bytes.
`fixtures/audit` holds a chain of each event version with its bytes and hashes, computed by a separate reference
encoder. `tests/vectors.rs` replays them.

## Database guards

`migrations/0001_baukit_audit.sql` creates the tables and triggers. Copy it into the product's
migrations directory. It follows `docs/migrations/authoring-sql-migrations.md`: it sets
`lock_timeout` and `statement_timeout` first, and a second run changes nothing. `event_version` is
a `bigint` whose CHECK keeps it between 1 and `u32::MAX`, the range the entry bytes encode.

The triggers raise SQLSTATE `42501` for:

- any `UPDATE` of an entry, except setting a present payload to `NULL` with every other column
  unchanged (retention redaction; the digest stays, so the chain still verifies);
- any `DELETE` of an entry at or above the anchor of its chain, and any `TRUNCATE`;
- moving a head backwards, changing a hash without a new entry, or deleting a head.

Appends lock the head row of the chain with `SELECT ... FOR UPDATE`, so parallel appends to one chain
queue up and the `(tenant_id, seq)` primary key never sees a fork.

The triggers stop the application role. A database owner can drop them. The chain is what detects
that kind of change afterwards.

It does not detect everything. An owner who deletes all entries of a chain together with its head leaves no
break. That holds for each of the three chains, so all sales or all consents of a tenant can go this way while
its main chain still verifies. Keep backups that this person cannot change.

So do not let the API and the worker log in as the owner of the tables. Their login needs these rights:

| Table | Rights |
| --- | --- |
| `baukit_audit_entries` | `SELECT`, `INSERT`, and for the purge `DELETE` and `UPDATE (payload)` |
| `baukit_audit_heads` | `SELECT`, `INSERT`, `UPDATE` |

`SELECT ... FOR UPDATE` on the entries is covered by `UPDATE (payload)`. A login that only appends needs
neither `DELETE` nor `UPDATE (payload)`. See [Retention](#retention) for a purge with a login of its own.

`migrations/0004_baukit_audit_archive.sql` adds the tables of the [archive](#the-archive-of-the-chains). Its triggers on
`baukit_audit_heads` keep one row for each chain, also in a product without an archive. They run with the rights of
the login that applied the migration, so appends and the purge need no new rights. No login of the API or the
worker should write these tables. Revoke `INSERT`, `UPDATE` and `DELETE` when your default privileges give them.
Without the activity feed, delete the statement `ALTER TABLE baukit_activity_entries VALIDATE CONSTRAINT ...` from your
copy before you apply it. It fails without that table, and the rest of the file does not need the feed.

Two kinds of logins need `SELECT` on `baukit_audit_archived_consents` once an archive is configured: one that records the
erasure of an account, and one that runs the purge. A login that only appends other events never reads it.

The triggers of these tables also raise SQLSTATE `42501` for:

- a new anchor of an archived chain that no stored segment ends at, so the purge cannot delete an entry that
  the archive does not hold;
- any change of a segment other than `writing` to `stored` or `abandoned`, `stored` to `expiring`, and
  `abandoned` or `expiring` to `emptied`;
- a deleted segment that is not `emptied`;
- a start of the archive that skips more than its first segment, and any `TRUNCATE`.

## Retention

`RetentionPolicy` says how long the entries of a data class stay:

| Data class | Default | Counts from |
|---|---|---|
| security, privacy, administration | 400 days | the entry |
| consent | 3 years | the end of the consent |
| billing | 10 years, fixed | the end of the calendar year of the entry |

`RetentionPolicy::with_days` changes a period, but not the one of billing. The end of a year is midnight in UTC.
A sale in the last 14 hours of a year counts for the next year, because it is New Year already in some time
zones.

A consent ends with the next `consent_changed` of the same account and purpose, or with the erasure of the
account. Until then its entry stays, however old it is. A withdrawal counts from its own time.

Retention works on one chain after the other, main, consent, billing. In each chain it does two things:

1. It redacts the payload of expired entries. The row and its digest stay. Appends go on meanwhile.
2. It moves the anchor of the chain towards the first entry that has not expired, records the
   `prev_hash` of the entry at the new anchor as `anchor_prev_hash`, and deletes every row below it.
   Appends to the chain wait for this transaction.

`AuditLog::retain_batch` does one step for at most `limit` rows in a transaction of its own. It takes a
`RetentionCursor` and returns the one for the next batch, or `None` when all chains are done. A redaction goes
on after the last entry it redacted, so no batch looks at the active consents before it again.
`AuditLog::apply_retention` runs all batches from `RetentionCursor::START`.

The verifier starts at the anchor with `anchor_prev_hash`, so the rest of the chain still verifies.
An entry that stays longer holds back deletion of the rows after it in its chain, but those rows lose their
payload on time. What stays of them is the time, the type and the pseudonym. In the consent chain an active
consent does that to the consents after it, and each verification reads them. No login or other entry of the
main chain waits for a consent or a sale.

## Verification and the recurring job

`ChainVerification::verify_all` walks the three chains of every tenant, each from its anchor to the head it read
first. It then checks up to 500 entries appended during the walk, so an append is never a break. If retention moves
the anchor past the walk, the walk starts again from the new anchor. It records:

| Metric | Type | Labels |
|---|---|---|
| `audit_chain_verifications_total` | counter | `outcome`: `intact`, `broken`, `error` |
| `audit_chain_broken_tenants` | gauge | none |
| `audit_chain_last_verified_timestamp_seconds` | gauge | none |

The first two count tenants. A tenant with a break in any chain counts once as `broken`, and the log line names the
chain.

It returns an error when it could not read a chain. It verifies the others first, and it sets the two
gauges only when it found a break in that case. The timestamp is the time at which this process last set
`audit_chain_broken_tenants`. With several workers, the count of the newest timestamp is the current one.

`AuditMaintenanceJob` is a `baukit-jobs` handler for the daily `audit.maintenance` job. It verifies
first and applies retention second, so retention never deletes rows before a break in them is
counted. A tenant whose chain could not be read keeps its rows, and the job fails and tries again.
Register it with `WorkerRunner::with_recurring(job.recurring())` and call
`enqueue_initial` at worker start. A product with a `baukit_ops::maintenance::Maintenance` run merges
`baukit_audit::purges(log, policy)` into it instead, which does the same work. The
`BaukitAuditChainBroken` alert fires on that count. Its runbook is `docs/runbooks/app/audit-chain-broken.md`.

The audit purge uses the pool of its log, not the pool of the maintenance run. To keep `DELETE` and
`UPDATE (payload)` away from the login of the product, connect with a second one:

```rust,ignore
let audit_log = PostgresAuditLog::new(retention_pool);
let purges = Purges::new()
    .with_all(baukit_auth::purges(&pool))
    .with_all(baukit_audit::purges(audit_log, RetentionPolicy::default()));
let maintenance = Maintenance::new(pool, purges);
```

The second login needs `SELECT`, `DELETE` and `UPDATE (payload)` on `baukit_audit_entries`, and `SELECT` and
`UPDATE` on `baukit_audit_heads`.

## The activity feed

The audit log is for the operator. The feature `activity` adds a second log that the owner of an account
reads: which app, token or person did what. It has its own tables, no hash chain and no payload. Copy
`migrations/0002_baukit_activity.sql` and `migrations/0003_baukit_activity_decisions.sql` after the first one, or
take them from `POSTGRES_ACTIVITY_MIGRATION_SQL` and `POSTGRES_ACTIVITY_DECISIONS_MIGRATION_SQL`.

```rust,ignore
#[derive(Clone, Copy)]
enum NoteActivity { Updated, Deleted }

impl ActivityAction for NoteActivity {
    fn code(&self) -> &'static str {
        match self { Self::Updated => "note.updated", Self::Deleted => "note.deleted" }
    }
    fn target_kind(&self) -> Option<&'static str> { Some("note") }
    fn merges_repeats(&self) -> bool { matches!(self, Self::Updated) }
}

let activity = NewActivity {
    owner: FeedOwner::Account(account),
    actor: ActivityActor::Owner,
    via: Via::ApiToken(token),
    action: NoteActivity::Deleted,
    target: Some(note),
    count: NonZeroU32::MIN,
    outcome: Outcome::Succeeded,
    decision: None,
};
log.record_in(&mut transaction, activity, now).await?;
```

An entry holds codes, ids, a time and a count. The types take no text of a user, and the table has CHECKs
for the codes. So a title, a name or an IP address has no place in it. Look up names when you show the
feed.

When an agent had to ask first, `decision` holds the answer of the owner and the id of the pending action. An
approved action keeps the agent as `via` and gets `ActivityDecision::Approved`. A rejection gets
`ActivityDecision::Rejected` and the outcome `Denied`. Leave its `target` empty, because nothing happened to the
object.

### Repeated edits

An editor that saves every few seconds would fill the feed. When `merges_repeats` is `true`, a repeat within
10 minutes of an entry raises the count of that entry. Owner, actor, credential, action, object and outcome
must be the same. The entry keeps the time of its first edit, so a long session gets one entry per
10 minutes. Answer `false` for actions whose order matters, such as delete and restore.

An entry with a `decision` never merges.

A batch writes one entry with its count and no target. Such entries never merge. Do not record each object of
a batch on its own: every merging record holds one advisory lock until the transaction ends.

A repeat waits for an open transaction that recorded the same edit. Two edits of one object already wait
for each other at the row of the object, if you record after the change. Other edits do not wait, with one
exception. The first entry of an owner creates the feed, so a second first entry of that owner waits until
the first transaction ends. The same holds for the feed of a member who acts for the first time.

### Reading

`ActivityLog::list` returns one page of one owner, newest first. A period has at most three months, a
page 200 entries, a filter 32 actions. There is no total. A page that takes longer than 2 seconds fails. The
query walks the primary key `(feed, id)` between two ids made from the period, so it needs no sort and no
other index. A filter that matches little still reads the entries of the owner in the period. With
500,000 entries in memory such a page took about 50 ms.

`ActivityFilter::with_via` keeps the entries of one API token or client grant, or with `ViaFilter::OwnSession`
what the owner did without a token or an agent.

[baukit-data-subject](../baukit-data-subject/README.md#activity) has the route `GET /me/activity` on top of it.

### Security events

A user wants to see sign-ins, tokens and connected apps next to the changes of notes. `FeedAuditEvents` of
baukit-erasure, with the feature `activity`, takes the place of `PostgresAuditEvents`. It writes the audit entry
and a copy in the feed in one transaction.

| Action | Code in the feed | Object |
|---|---|---|
| `login` | `account.login` | |
| `role_changed` | `role.granted`, `role.revoked` | |
| `api_token_created`, `api_token_revoked` | `api_token.created`, `api_token.revoked` | the token |
| `client_grant_changed` | `client_grant.created`, `.changed`, `.revoked`, `.reconnected` | the grant |
| `data_exported` | `data.exported` | |
| `consent_changed` | `consent.granted`, `consent.withdrawn` | |
| `confidential_read` by someone else | `data.opened` | |

`SecurityActivity::ALL` lists the values, so a product can test that each code has a label. The other events
stay out of the feed. The name of a role and the purpose of a consent are not in it either.

An action of someone else shows as support, without the person and without the credential.

### Erasure, retention and rights

`forget_in` deletes the feed of an account with all its entries, in the transaction of the erasure. The entries
that the account left in the feed of an organization stay and show a former member. `record_in` creates a
missing feed, so call it behind the erasure fence.

`activity_purges(log)` deletes entries after 400 days. Merge it into the maintenance run.

| Table | Rights |
| --- | --- |
| `baukit_activity_feeds` | `SELECT`, `INSERT`, `DELETE` |
| `baukit_activity_entries` | `SELECT`, `INSERT`, `DELETE`, `UPDATE (item_count)` |

The purge selects its batch with `FOR UPDATE`, which `UPDATE (item_count)` covers.

## The archive port

The feature `archive` adds `ArchiveStore`, the port to object storage for archived entries.
[baukit-archive-s3](../baukit-archive-s3/README.md) implements it for S3. An object is written once, read and
deleted, never changed.

```rust
use baukit_audit::{ArchiveDigest, ArchiveKey, ArchiveStore as _};

let key = ArchiveKey::new("chain/0198c1/headers.v1")?;
let digest = ArchiveDigest::of(&body);
store.put(&key, body).await?;
let read_back = store.read_verified(&key, &digest).await?;
```

Delete the rows only after `read_verified` succeeded. It reads the whole object and compares its length and
SHA-256. `read_range` returns all bytes of the range or an error, never a shorter part.

| `ArchiveError` | Meaning for the caller |
| --- | --- |
| `NotFound` | The store answered that the object is absent. No other kind says that. |
| `AlreadyExists` | The key is taken, perhaps by an earlier attempt whose answer got lost. `read_verified` tells whether the object is the same. |
| `Unavailable` | The store did not answer or was overloaded. The outcome of a write or deletion is unknown. Try again later. |
| `Denied`, `Unexpected` | The credentials, their rights or the setup are wrong, such as a bucket that does not exist. A retry does not help. |
| `OutOfRange`, `Incomplete`, `DigestMismatch` | The object is not what was written. Keep the rows. |
| `InvalidInput` | An empty body or range, a body over the limit of the store, or a key with other characters than `A-Z a-z 0-9 . _ - /`. |

`delete` succeeds for an absent object, so a repeated call is no error.

The archive job needs a store whose `put` fails on a taken name, also when two calls run at the same time. The check at
the start of each run puts one object twice. A store that replaces the object gets nothing more:
the job ends with `AuditArchiveError::ReplacesObjects`. There is no other mode for such a store.

A `put` that ended with `Unavailable` can take effect after the call has ended. The object can then appear even
after a `delete` of the same key that succeeded in between. So a `delete` right after such a `put` does not prove
that the key stays empty.

`MemoryArchiveStore` (features `archive` and `test-support`) can be set to unreachable, can let a `put` land
after its error (`delay_next_put`, `land_delayed_puts`) and can damage an object. `check_archive_store_conformance` checks any implementation against the contract.

## The archive of the chains

The feature `archive-job` adds `AuditArchive`. It moves entries that are older than 92 days from PostgreSQL into an
`ArchiveStore`. Nothing runs until a product opens one and calls it.

```rust
let stores = ArchiveStores::One(NamedStore { id: StoreId::new("archive-eu-1")?, store });
let archive = AuditArchive::open(pool, stores.clone(), &policy).await?;
let done = archive.archive_chains().await?;
```

You choose the `StoreId`, 1 to 32 characters from `a-z`, `0-9` and `-`. Each segment records the ids of the stores that hold
its copies, so treat an id as data. It names the objects, not the address or the credentials:

- Moving to another bucket keeps the id if you copy every object first.
- An empty bucket gets a new id. With an old id the job stops, because the bucket has lost the object that names its database.
- The order of `first` and `second` has no meaning. You can swap them.

`open` fails without `migrations/0004_baukit_audit_archive.sql`, when a period of the `RetentionPolicy` is
99 days or shorter, and when the login lacks a right. `MissingRight` names the right and the table.

`archive_chains` takes the chain with the oldest entry first and goes on until nothing is due or 2 minutes have passed.
Then `unfinished` is true and the next call goes on. A segment holds at most
7 days, 5,000 entries and 32 MiB of payloads of one chain. A run on a chain goes like this:

1. It commits a row for the segment, with a new random name and a deadline 30 minutes later.
2. It reads the entries in one snapshot and checks their hashes.
3. It writes each object and reads it back with its SHA-256.
4. In one transaction it checks that the row is still its own, records the segment, moves the anchor and
   deletes the entries. When the deleted rows are not the ones of the segment, it rolls back.

A run that stops anywhere before the end of step 4 leaves all entries in PostgreSQL. The next run on that chain
starts after the deadline, with new names. A chain with an error waits a day, and the other chains go on. That covers a
broken hash and an object that the store refuses. `held_back` counts these chains, and the call returns the first store error
after the others are done. After store errors in 3 chains in a row the call ends, so a store that is down does not cost
a timeout for each chain. `in_future` counts chains that begin with a time in the future. Appends to the chains of the tenant wait during step 4.

A segment of a chain has one object with the entries without their payloads, and one object for the payloads of each
data class.

Billing entries leave PostgreSQL only with `ArchiveStores::Two`. Then every object of every chain goes to both stores
and is read back from both, so main and consent entries have two copies too. Before
the first write to the second store the run checks that it has no object of this name. If it has one, both stores are the
same bucket and the run stops with `AuditArchiveError::SameStore`. Two stores with one id give the same error. A product may lock the second bucket on its side.

If a store leaves the settings, nothing touches the segments that have a copy in it. Their rows and all their objects
stay. `remove_expired` counts these segments as `out_of_reach` and `verify_chains` counts their chains, from the first run
on. Payloads in them then outlive their period, so remove a store only after its segments expired. When the store is
back under its id, the next call deletes them.

### The purge and expiry

Once a chain has a segment, the purge deletes none of its entries. It still clears expired payloads. The entries leave through
the archive, and `remove_expired` deletes them there:

- The payload object of a data class goes when its last entry has expired. A consent counts from its end, also when the
  entry that ended it is still in PostgreSQL or in the other chain. So a payload can stay up to 7 days longer than its
  period, the span of a segment.
- An object that a store refuses to delete stays with its row. The other objects go, `refused` counts it, and the next
  call tries again, in random order and after the objects that expired since. Before the first delete the row is marked, so verification no longer expects the object.
- A consent without its row in `baukit_audit_archived_consents` keeps the payload, because nobody knows when it ended.
  `unknown_consents` counts these objects.
- Each of the two steps, payloads and segments, ends after 1 minute. Then `unfinished` is true.
- A segment goes when only its headers are left, and only the first one of its chain, so the rest still links up.
- What a crashed run left goes 24 hours after its deadline. No write of that run can still arrive then. Every delete of an
  object waits for this time.

A trigger on the entries records the end of an archived consent in the transaction that writes the withdrawal or the
erasure. The run that moves a consent also writes the head of the other chain, so an ending there waits for the run and
then sees the archived consent. In a `REPEATABLE READ` or `SERIALIZABLE` transaction that began before the run ended,
PostgreSQL refuses the append with SQLSTATE `40001`. Call `append_in_transaction` under `READ COMMITTED`, or repeat the
whole transaction after this error. The trigger holds for a binary from before the archive too, and the end stays when the purge clears the payload of the
withdrawal before the archive takes it.

If you turn the archive off, the purge still deletes no entries of an archived chain. Keep the job running
until the last segment has expired.

A login that records an erasure or runs the purge needs `SELECT` on `baukit_audit_archived_consents` once an archive is
configured. The login of the archive job needs these rights, and no other login should write the archive tables:

```sql
GRANT SELECT, INSERT, UPDATE ON baukit_audit_heads TO archive_login;
GRANT SELECT, DELETE ON baukit_audit_entries TO archive_login;
GRANT SELECT, UPDATE ON baukit_audit_archive_chains TO archive_login;
GRANT SELECT, INSERT, UPDATE, DELETE ON baukit_audit_archive_segments, baukit_audit_archive_objects,
    baukit_audit_archived_consents TO archive_login;
GRANT SELECT, INSERT, UPDATE ON baukit_audit_archive_owners TO archive_login;
-- Only with the archive of the activity log:
GRANT SELECT, DELETE ON baukit_activity_entries TO archive_login;
GRANT SELECT, UPDATE ON baukit_activity_feeds TO archive_login;
GRANT SELECT, INSERT ON baukit_activity_feed_keys, baukit_activity_blocks TO archive_login;
```

A delete ends the bytes only in a bucket without versions. With versioning the old version stays, and with an object lock the
store refuses the delete. Give a versioned bucket a lifecycle rule that removes old versions, and count its days on top of
the retention period that you tell your users.

### One store, one database

A store belongs to one database. A copy of the database that works on the same store could delete the objects of the original,
and they are the only copy of the entries. So each store has the object `owner/database` with a random id, and
`baukit_audit_archive_owners` has the same id. Each run claims the store at its start, and again before each transaction that
deletes rows and each batch of deletes in the store. A claim is the object `owner/run-<number>` with the next number and
a random value. The database gets the value first, then the store the object. A crash between any two of these steps leaves a
state from which the next run goes on.

Old claims go in blocks of 100. When the last claim lies behind a block, the job puts the marker `owner/closed-to-<number>`
with the number of the last claim in the block. Only after the store confirmed the marker does the job delete claims of
that block, up to 10 with each new claim. Nothing deletes a marker. After each `put` of a claim the job checks that the
block of its previous claim has no marker.

So a copy finds the next number taken or its block closed. The run then ends with `AuditArchiveError::NotTheOwner` before it
writes or deletes anything. Whichever of the two claims first goes on. An object lock on the claims changes nothing, because
the next number is taken anyway. A `put` of a deleted claim that arrives late leaves one small object below `owner/`, and
the marker still stops the copy.

A store holds at most 101 claims this way, and at most 100 after a run, one marker for each 100 claims, and
`owner/database`. An object lock or a marker that the store does not take keeps more claims until it ends. No lifecycle rule
may delete objects below `owner/`, because a copy could go on without them.

A database that was restored or moved has a new system identifier or a new timeline. So does one that failed over to a
replica. It waits for 36 hours before its first claim, with `AuditArchiveError::Waiting`, so a person can stop the old one.
After a failover there is nothing to do. Without a change the job can't see a copy
until one of the two has claimed. That leaves these limits:

- A copy of the volume, such as a snapshot, has the same identifier and timeline and doesn't wait. When it runs before the
  original does, the copy goes on and the original is refused. Every entry is still in one of the two databases or in the
  store then.
- Such a copy can lose entries in one case. It was taken after the original claimed and before the transaction that the claim
  was for, and it claims before the original does again. The copy then takes the segment for one of a run that crashed, and
  deletes it after 24 hours and the deadline of that run. The original deleted its rows because of that segment. So stop the
  original for good before a volume copy starts.
- A logical dump into another cluster has another identifier, so it waits. A dump into the same cluster does not.

### The archive of the activity log

`ActivityArchive` does the same for the [activity feed](#the-activity-feed). It needs
`migrations/0005_baukit_activity_archive.sql`, which comes after the migrations of `baukit-credential-vault`. A product that
archives only the chains leaves it out, and `ActivityArchive::open` then fails with the name of the file.

```rust
let feeds = ActivityArchive::open(pool, stores, keys).await?;
let done = feeds.archive_feeds().await?;
```

`archive_feeds` has the same limit of 2 minutes. When an entry of a feed can't be read or the key of the feed does
not open, the entries of that feed that are still in PostgreSQL stay there. `held_back` counts the feed, and the other
feeds go on. `entries` fails for a feed whose key does not open.

One segment holds a sealed block for each feed. Each feed has its own key, and the key ring of `keys` seals that key in
PostgreSQL. `forget_in` deletes the feed and with it the key, so an erasure needs no call to the store. The sealed bytes stay
until the segment expires. Pass `ActivityFeedKeyRows` to the rotation of the ring, or the ring can't delete an old key.

`ActivityLog::list` reads only PostgreSQL. `entries` reads both places, for the answer to an access request. It returns the
entries of a period newest first in stretches, and `next` of one is `before` of the following. An entry that the archive
moves between two of them comes exactly once. A stretch can be empty and still have a `next`:

```rust
let owner = FeedOwner::Account(account);
let period = ActivityPeriod::new(from, to)?;
let mut before = None;
loop {
    let stretch = feeds.entries(owner, &period, before).await?;
    write_out(stretch.entries);
    before = stretch.next;
    if before.is_none() {
        break;
    }
}
```

A segment goes when its last entry is 400 days old.

### Requests for archived activity

A user can ask for the archived entries of the own feed. `PostgresActivityRequests` takes the request, and the
`ActivityRequestJob` of a worker collects the entries of both places. Both need
`migrations/0006_baukit_activity_requests.sql`. The routes are in
[baukit-data-subject](../baukit-data-subject/README.md#archived-activity).

```rust
let requests = PostgresActivityRequests::new(pool.clone(), ring, events, job_store);
let job = ActivityRequestJob::open(feeds, notice).await?;
let purges = activity_request_purges(pool);
```

`ring` is the key ring of the archive. Take the `FeedAuditEvents` of baukit-erasure as `events`, so the user sees
`data.exported` in the feed. `notice` tells the user that the result is ready. The text must not name the entries
or the period, because a lock screen shows it. A crash can send it twice.

- An account has one open request and makes at most 3 in 30 days. A failed one does not count.
- A request without a result after 2 days counts as failed, also when no worker ran.
- The result opens for 7 days. The read checks the time, so it ends without a worker too. `activity_request_purges`
  deletes the rows of the result after that and the request after 30 days. Merge it into the maintenance run.
- The key of the feed seals each page. An erasure deletes the key, the requests and the results with the feed. A
  rotation of the ring seals only the key of the feed again, so a result stays readable.
- A page of a result leaves out entries that are 400 days old by then.

The login of the API needs `SELECT, INSERT, UPDATE` on `baukit_activity_requests`, `SELECT, DELETE` on
`baukit_activity_request_parts`, `SELECT` on `baukit_activity_feed_keys` and also `UPDATE` on `baukit_activity_feeds`, for
the lock that makes two requests wait for each other. The login of the worker needs the rights of the archive job and
`SELECT, UPDATE` on the first and `SELECT, INSERT, DELETE` on the second table. The purge needs `SELECT, UPDATE, DELETE`
on both.

### Verification of the archive

`verify_chains` reads the objects of the archived chains back, from both stores when there are two, and checks that the
entries link up from the first archived one to the first entry row. `ChainVerification` checks the chain from that row on.
A missing or changed object is a broken chain. A store that does not answer is an error. A chain with a segment in a
store that is not configured counts as `out_of_reach`, not as broken, and its other segments are still read. An expired
payload object that the cleanup has marked for deletion is not read, whether it is still there or not.

A chain that the store does not give out keeps its last result, and `unread` counts it. The call goes on with the other
chains and returns the error at the end. It stops after 3 such chains in a row.

`verify_chains` also reads the segments of the activity log, for at most 30 seconds in a call. Each segment gets a check once
in 30 days, and a broken one every day. `broken_activity` counts the segments whose last check failed. This needs no key,
because it compares the sealed bytes with their SHA-256.

A call takes the chain with the oldest check first and starts no new segment after 2 minutes. Then `unfinished` is true, and
the next call goes on behind the last segment it read. The result counts each chain by its last finished check, which
`baukit_audit_archive_chains` keeps, and `unchecked` counts the chains that never had one. The cost of a full pass grows
with the archive.

### The job

`AuditArchiveJob` runs all of it once a day: it verifies, archives the chains, archives the activity log and deletes what
expired. Each attempt begins one step later than the one before, so a slow step does not take the time of the same
later step again and again. A step that fails does not keep the later ones from their work. When a step ran out of time, the job goes on
1 second later, up to 48 times for one day. It verifies each chain once a day, and goes on the next day when the time was not enough.
The worker must allow a run of 10 minutes, the default `job_timeout`.

```rust
let job = AuditArchiveJob::new(archive, job_store)?.with_activity(feeds);
job.enqueue_initial(now).await?;
let recurring = job.recurring();
```

| Metric | Meaning |
| --- | --- |
| `audit_archive_runs_total{result}` | `completed`, `failed`, `waiting` while a moved database waits, and `incomplete` when it left something out: a chain or a feed that an error held back, a segment in a store that is not configured, a refused delete, or work left after the last of the 48 continuations. A run that only goes on later is not counted |
| `audit_archive_oldest_due_age_seconds` | The age of the oldest entry that should be in the archive, 0 when there is none |
| `audit_archive_oldest_due_updated_timestamp_seconds` | The Unix time at which this worker last set the age. The alert uses the newest one |
| `audit_archive_broken_chains` | Chains and segments of the activity log whose archive failed its last verification. A chain that can't be read counts by its last result. Not set while none is broken and one never had a check |
| `audit_archive_last_verified_timestamp_seconds` | The Unix time at which this worker last set the broken chains. The alert uses the newest one |
| `audit_archive_oldest_held_age_seconds` | The longest time that an object stayed after it could have been deleted, 0 when none waits |
| `audit_archive_oldest_held_updated_timestamp_seconds` | The Unix time at which this worker last set that age. The alert uses the newest one |
| `audit_archive_refused_timestamp_seconds` | The Unix time at which this worker last stopped because a store does not belong to its database |
| `audit_archive_claimed_timestamp_seconds` | The Unix time at which this worker last claimed its stores. The alert fires while the newest refusal is later |

### After a restore

Stop the old database for good first. The objects of segments that it stored after the backup have no row in the restored one,
and nothing deletes them. The restored database also has the accounts again that were erased since the backup. The runbook of
`BaukitAuditArchiveRefused` in `docs/runbooks/app/audit-archive-refused.md` has the commands: it lists the objects without a
row, repeats the erasures and lets the restored database take over the stores.
