# Product-profile erasure contract

**Status:** Contract and conformance boundary.
**Applies to:** Authenticated products that erase a user's product data.
**Related:** [data subject requests](./data-subject-contract.md),
[local-data ownership](./local-data-ownership-contract.md),
[analytics privacy](./analytics-privacy-contract.md), and
[`@baukit/api-runtime`](../../typescript/packages/api-runtime/README.md).

Product-profile erasure deletes the product's user data. The product chooses
whether to delete its identity-provider account through `IdentityRetention` in
`ErasureService::new`. `baukit-erasure` coordinates the database transaction,
receipt, fence, and any requested identity deletion. The product supplies its
owned-row deletion callback and its inventory. The client composition remains in
`@baukit/data-contracts`.

The database transaction is the acceptance boundary. A failure before commit
leaves both systems unchanged. After commit, the product rows are gone.
In `IdentityRetention::Delete` mode, identity deletion is durable. A provider
outage can leave identity deletion pending temporarily. The fence blocks old
access tokens and profile recreation while the worker retries. Failed operations
require operator repair and rerun. The user must not start another deletion.

Use `IdentityRetention::Retain` when multiple apps share the same provider
account, such as a Clerk production instance with satellite domains. It leaves
the provider account and sessions in place so other apps can keep using them.
Product erasure, the completed receipt and its completion timestamp, and the
subject fence commit in the same transaction. It creates no identity deletion
job and makes no provider call. DELETE returns 200, and status lookup and
same-key replay report completed. Old sessions stay fenced. After completion,
the same `sub` can log in again and create a fresh, empty profile. Retain mode
needs no deleter, provider ID, inline timeout or maximum attempts. Delete mode
requires all four settings and validates the provider ID, timeout and attempts.

## 1. Client operation

The client follows this order:

1. Run pre-server hooks, such as push-token unregister. These hooks are best
   effort and run in array order. Record a safe warning for each failure and
   continue to the server request.
2. Request authoritative server erasure with a stable idempotency key. Confirmed
   server success is either completed erasure or durable acceptance of an
   asynchronous operation after database deletion has committed and processor
   work has been registered.
3. After that confirmed server success, close and erase the active local
   partition, including its safe identity-registry entry.
4. Run sign-out in a `finally` path around local deletion. Sign-out therefore runs
   after confirmed server success even when local deletion fails.

A confirmed server failure stops before local deletion and sign-out. The session
and local partition remain available so the user can retry or recover. A timeout,
connection loss, cancellation, or unreadable response is not a confirmed server
failure because the server may already have committed the erasure.

`@baukit/data-contracts` exports
`eraseProductProfile(dependencies: ProductProfileErasureDependencies)`. Its
dependencies are optional `beforeServerErase` hooks and required
`eraseServerProfile`, `eraseLocalPartition`, and `signOut` functions. The helper
does not create an idempotency key, issue HTTP requests, or poll operation status.
The product-owned `eraseServerProfile` adapter performs that work and returns an
`ErasureReceipt`:

```ts
type ErasureReceipt =
  | { readonly operationId: string | null; readonly status: "completed" }
  | { readonly operationId: string | null; readonly status: "pending" };
```

An operation ID is non-empty when present. Every Rust HTTP receipt has a UUID,
including pending receipts. The client can also return a local pending receipt
with a null operation ID when a 401 `profile_erased` fence confirms that product
rows are gone without supplying a receipt. This confirmation does not prove that
identity deletion finished, and it cannot be polled without an operation ID.
The helper treats a returned receipt with an invalid status or operation ID
as an ambiguous, unreadable server response. It preserves local data and the
session until the product reconciles the server outcome.

The result is a `ProductProfileErasureResult` with one of these exact `status`
values:

| Status | Result |
| --- | --- |
| `erased` | The server returned a completed receipt, and local erasure and sign-out succeeded. The result includes `receipt` and `warnings`. |
| `pending` | Product erasure is confirmed, and local erasure and sign-out succeeded. Identity deletion is still pending or its completion is unknown after a fence confirmation. The result includes `receipt` and `warnings`. |
| `server-failure` | A `beforeServerErase` hook (stop sync, flush) or the durable erasure marker write failed, so the server call never ran (`error.stage` is `before-server`), or `eraseServerProfile` rejected with a failure that was not marked ambiguous. Local erasure and sign-out did not run. |
| `ambiguous` | `eraseServerProfile` rejected with `AmbiguousProductProfileErasureError` or an object whose `code` is `product_profile_erasure_ambiguous`. Local erasure and sign-out did not run. |
| `local-failure` | Server acceptance succeeded but local erasure failed. Sign-out was still attempted. The result includes `signOutError`, which is either a sign-out issue or `null`. |
| `signout-failure` | Server acceptance and local erasure succeeded, but sign-out failed. |

The shared `deletion-outcomes.json` fixture adds two test-policy fields outside
`ProductProfileErasureResult`. `serverRetry` is `retry` for `server-failure`,
`reconcile` for `ambiguous`, and `not-required` for the other outcomes.
`sessionRetained` is `true` for `server-failure`, `ambiguous`, and
`signout-failure`; it is `false` after the other outcomes.

Warnings and errors are `ProductProfileErasureIssue` values. Their `stage` is
`before-server`, `server`, `local`, or `sign-out`. Their `cause` is a bounded
error class name, not the original message. Unknown custom `Error` names become
`Error`, and non-`Error` values become `UnknownError`.

A local failure after server success must remain visible to the product so it can
tell the user that device cleanup is incomplete. The product must not present
that result as a full success. Products normally inject
a small `eraseLocalPartition` adapter that awaits
`ScopedPersistenceLifecycle.eraseActivePartition()` and handles its boolean
result. The lifecycle marks the account as erased, closes the store, resets
user-scoped memory, deletes device data, and removes the registry entry in that
order. When a step fails, the next transition finishes the erasure.

Pass `erasureMarker` here and to the lifecycle, so a crash can neither leave the data of an
erased profile on the device nor delete the data of a profile that still exists. The mark has
two stages. `asked` is stored before the request, `confirmed` after a valid receipt.

| Stage at a start | What the lifecycle does |
| --- | --- |
| `confirmed` | The first transition deletes the partition, whoever signs in or nobody, also when it has unsent changes and the device is offline. |
| `asked`, the account is signed in | The partition opens. A 401 `profile_erased` deletes it, and an answer that names the profile removes the mark. Offline it stays open until one of them arrives. |
| `asked`, nobody or another account is signed in | The partition stays closed and on the device. `unansweredErasures` lists it, and the signed-out page offers to delete it. No time limit deletes it. |

A definite refusal removes an `asked` mark that this request wrote. An ambiguous outcome keeps
it. So does an `erasure_operation_failed` answer, because the rows of the product may be gone.
When `confirmed` cannot be stored, the result has a warning and the local deletion goes on.
A stored mark without a stage reads as `asked`.

`erase` must succeed when the
data is already gone, because any step can run twice. With a custom `resolveStore` the
registry does not list the partition, and the erasure finishes only when the same subject is
selected again.

Logs may contain bounded operation state, stable error codes, request IDs, an
opaque receipt ID, and the failed cleanup class. They must not contain email,
provider subject, access tokens, request bodies, resource contents, exported
data, object keys derived from user content, or local record values.

## 2. Ambiguous outcomes and idempotency

Create and retain an idempotency key before the first server request. Reuse the
same key after a timeout or connection loss. Do not erase local data or report
server acceptance until a retry or operation-status lookup confirms completed
erasure or a durably accepted asynchronous operation.

The product adapter must classify a timeout, connection loss, cancellation, or
unreadable response as ambiguous by rejecting with
`AmbiguousProductProfileErasureError`. That client error has the stable code
`product_profile_erasure_ambiguous`. An ordinary rejection is returned as
`server-failure`, so the helper cannot infer ambiguity from an error name such as
`TimeoutError` alone.

The server associates the idempotency key with the authenticated product profile
and erasure request. Reusing the key for the same request returns the same receipt
and the same terminal result. It must not start another erasure operation or
create a replacement profile. Reusing a key for an incompatible request is a
conflict.

An asynchronous operation has an opaque erasure operation ID, receipt ID, and a
safe status endpoint. The client persists enough non-sensitive operation state to
resume reconciliation after a restart. Status values distinguish at least
`pending`, `completed`, and `failed`. Completed receipts are immutable. Operators may repair the cause of a failed operation and requeue its
retained job, which returns the operation to `pending`. Status
lookup is authorized for the same identity and must not reveal whether another
user's receipt exists.

Those operation-status values belong to the product's HTTP protocol. They are
separate from `ErasureReceipt.status`, whose values are `completed` and
`pending`, and from the six `ProductProfileErasureResult.status` values above.

## 3. Product-owned HTTP responses and errors

Generated authenticated backends expose `DELETE /me` and
`GET /me/erasures/{operationId}`. Both require the token's subject. DELETE
requires one `Idempotency-Key` header with 16 to 128 visible ASCII characters.
The status endpoint compares the token subject's keyed hash with the receipt;
unknown and foreign operation IDs both return 404.

In delete mode, the server executes this sequence:

1. Lock the idempotency key and subject. Same-subject replay returns the stored
   receipt. A key that another subject used counts as unused, so no answer shows
   that it exists. A different key cannot start another erasure until a fresh
   login passes the fence after completion.
2. In one PostgreSQL transaction, call the product callback to erase every owned
   row and owned job, write a pending operation with keyed subject and key
   hashes, insert a keyed subject fence, and enqueue `identity.account.delete`
   through `PostgresJobStore::enqueue_in_transaction`. The job contains the raw
   subject, provider ID and operation ID. Its idempotency key is the operation
   ID. Any failure rolls back all four writes and the product deletion.
3. After commit, try identity deletion once with a short timeout. A provider 404
   succeeds. On success, update the receipt and delete the job together, then
   return 200. On failure, return 202 and let the worker retry with backoff.
4. The worker completes the same receipt and deletes the job in one transaction.
   Permanent failures and exhausted attempts mark the operation failed. This
   includes timeouts and expired final leases. Retain failed jobs for operator
   rerun, exclude them from general retention cleanup, and alert on failed
   operations. The fence remains active during repair.

Products using suite links call `erase_with_suite`. It runs the read-only
`ErasureService::preflight` before resolving the current profile's links and
sending peer revokes. Preflight validates the key and nonempty subject, returns
same-subject replay receipts, then checks the login
time against the fence. Replays and errors return without notifying peers.
Only `Proceed` sends revokes, then calls `erase`, which repeats every check under
its locks. No advisory lock is held across peer calls. Two concurrent first
requests with the same key may both notify for the current profile being erased.

The inline attempt locks the unclaimed job row and holds one pooled connection
while it calls the provider. This prevents a worker from claiming the same job.
Keep `inline_timeout` short; the template uses three seconds. The timeout covers
the entire provider call, including token acquisition and waiting for the token
cache, rather than giving token acquisition and deletion separate budgets.
Inline failures log the operation ID and error class without the subject.
Database completion failures also log their class and leave the durable job for
worker reconciliation.

Generated auth backends choose delete mode and run a supervised identity runner
inside the API in both flavors, with or without a separate worker. The optional
worker handles the item-created demo jobs. Each runner claims only its handler's
job types, so the two runners do not claim each other's jobs. Deploy the API
while identity erasures remain pending and alert if its runner fails.

A 200 body is
`{"status":"completed","operationId":"<uuid>","completedAt":"<RFC 3339>"}`.
A 202 body is `{"status":"pending","operationId":"<uuid>"}` with
`Location: /me/erasures/<operationId>`. DELETE replay keeps the operation ID.
A pending receipt follows the operation's current state, including completion
and its stable completion timestamp. A failed DELETE replay returns 200 with
`{"status":"failed","operationId":"<uuid>"}` and no `completedAt`.
The HTTP code confirms that the stored operation was read. Its body reports the
failure. Only a pending operation returns 202.

`createProfileErasureClient().erase()` rejects a failed receipt with
`ProfileErasureOperationFailedError`, code `erasure_operation_failed`, and the
existing `operationId`. This is a known failure, not an ambiguous transport
outcome. The client keeps the durable idempotency key. Reconciliation after
operator repair reuses that key and reads the same operation. `poll()` instead
returns `{ status: "failed", operationId }` and stops polling.

The UI must say that product rows are already erased and identity deletion
needs support. Keep the operation ID available for support and later status
checks. A retry may reconcile the same operation after repair; it must not
start a new deletion or claim that the earlier transaction rolled back.
Operators repair and rerun the retained job. The subject fence stays active.
The local erasure helper treats this rejection as `server-failure` and preserves
the session and local partition until the product resumes reconciliation.
The product adapter must save the error's operation ID before passing the
rejection to that helper, whose result contains only a bounded error class.

`fixtures/erasure/receipts-v1.json` pins pending, completed and failed DELETE
status/body pairs. Both Rust and TypeScript tests consume it.

GET returns 200 with status `pending`, `completed` or `failed`, the operation ID,
and `completedAt` only after completion. Every ordinary authenticated request
whose session fails the fence check returns 401 `profile_erased`. Status lookup
and DELETE reconciliation are allowed without resolving a profile. Subject
resolution checks the fence under the same transaction lock used by erasure
before any profile insert. Checking only in HTTP middleware leaves a creation
race.

Fences contain only HMAC-SHA256 subject hashes. Operations contain only keyed
hashes, timestamps and safe response bodies. Completed job rows are deleted
immediately, so no row retains the raw subject after completion. Fences remain
for the subject and record `erased_at` using the transaction's database `now()`.

Copy `POSTGRES_REONBOARDING_MIGRATION_SQL` after the 0001 erasure migration.
It adds `erased_at TIMESTAMPTZ NOT NULL DEFAULT now()`. The default backfills
existing fences with the migration time. Subjects erased before the upgrade can
re-onboard with any login whose `auth_time` is after the migration, once every
erasure operation completes. Their pre-erasure sessions stay fenced.

Copy `POSTGRES_OPERATION_ID_GUARD_MIGRATION_SQL` after 0002. It makes the
`erasure_job_failed` trigger skip a non-UUID `operationId` instead of raising.

The trigger is required. It alone sets an operation to `failed`, in the
transaction that fails the identity job. Without it the operation stays
`pending` after its job failed. 0003 and 0004 replace only the trigger's
function. `POSTGRES_JOB_TRIGGER_MIGRATION_SQL` after 0005 creates the trigger again
in a product that dropped it.

Copy `POSTGRES_CANCELLED_JOB_MIGRATION_SQL` after 0006. Cancelling an identity job
then ends the job and its operation as `failed`, and requeueing the job repairs
both. Before, the operation stayed `pending` with no job. The migration also
repairs operations that are already stuck. An operation whose cancelled job was
already purged ends `failed` with nothing to requeue.

Copy `POSTGRES_SUBJECT_KEY_INDEX_MIGRATION_SQL` and then
`POSTGRES_SUBJECT_KEYS_MIGRATION_SQL` after 0007, and apply both before the new
binaries start. They make a key hash unique for its subject instead of over all
subjects.

Copy `POSTGRES_OPERATION_REQUEUE_MIGRATION_SQL` after 0003. A failed operation
is one that no job will retry, and nothing completes it. With this migration,
requeueing the failed job returns the operation to `pending` in the same
transaction, and the worker can complete it. Until then every later session of
the subject stays fenced.

Copy `POSTGRES_HASH_KEYS_MIGRATION_SQL` after 0004 and after the data key
migration of `baukit-credential-vault`. Each fence and operation names the
managed key that hashed it, and that key stays until no row names it.

Pass the verified `principal.authenticated_at()` to `guard_subject`, `is_fenced`,
`reject_fenced_subject`, and `ErasureService::erase`. A fenced session passes
only when its `auth_time` is present and strictly greater than `erased_at`, and
every erasure operation for that subject is `completed`. `None`, an equal or
older login, and any pending or failed operation keep the session fenced.
Unfenced subjects are admitted without `auth_time`.

API-token principals use the token's `created_at` as their login time. The
mint endpoint must check the fence with the minting session's login time, so
a token issued before an erasure stays fenced and one issued after re-onboarding
passes. A product that resolves a token owner to the identity subject passes
`principal.authenticated_at()` to the fence like any other session.

The returning subject gets a new, empty profile. A new erasure key updates the
fence timestamp and rejects that session again. Old keys return their stored
receipts without deleting the new profile or moving the fence.

Clock skew fails closed only when the identity provider clock is behind the
database clock, because a fresh login can appear too old. A provider clock ahead
of the database can make a pre-erasure session appear newer than `erased_at` and
admit it after completion. The verifier checks future claims against the app
clock with its existing leeway, not against the database clock. Synchronize all
three clocks; the timestamp comparison alone cannot remove this residual risk.

Shared SSO clients must use `prompt=login` after `profile_erased`. A silent login
or refresh returns the old `auth_time`. Use
`clearSession({ reason: 'profile_erased', erased })` in auth-web and auth-native so the
next login requires fresh authentication. With a
browser session, auth-web also has the backend delete the session cookie. A browser that
hears nothing of the erasure gets `profile_erased` at its next refresh, when the erasure ends the
sessions with `erase_profile_browser_sessions`. `iat`
cannot replace `auth_time` because refresh changes the token's issuance time.

Clerk session tokens have no `auth_time`. A Retain-erased Clerk user stays fenced
until the product adds it through a Clerk JWT template. The claim must be the
time this session authenticated, as a numeric value unchanged on refresh. Never
use user-level values such as `{{user.last_sign_in_at}}`. A sign-in on another
device would advance the claim and admit an old pre-erasure session. Baukit does
not map another Clerk claim automatically. WorkOS also needs a JWT template
with this session's authentication time as `auth_time`; without it, re-onboarding
stays unavailable.

### Keycloak account deletion

`KeycloakAccountDeleter` uses client credentials for the backend confidential
client in the product realm. Grant its service account
`realm-management/manage-users`. Keycloak has no delete-only role; this grant
also permits other user-management operations. Reconciliation applies that role
mapping without rotating the existing client secret.

Deletion calls `DELETE {base}/admin/realms/{realm}/users/{subject}`. The OIDC
subject is Keycloak's user ID. Deleting the account ends its sessions. The admin
client caches tokens until shortly before expiry. Network failures, 5xx, 429 and
token failures are retryable. A 403 from the admin deletion endpoint or a 400 is
permanent and requires operator action.

The admin client has connect and request timeouts, disables redirects and
proxies, and requires HTTPS. An explicit local-development allowance permits
HTTP. It has its own reqwest client because `baukit-egress` blocks private
addresses and the local development Keycloak listens on loopback.

Load the client secret and hash key through `baukit_config::Secret`. Generated
local development uses the realm's local backend secret and a local hash key.
Other environments require configured secrets and HTTPS. Provision at least 32
random bytes for the hash key. Keep it stable and back it up with deployment
secrets. Changing it without migrating existing hashes invalidates fences and
receipt authorization. Never log credentials, tokens or subjects.

Every HTTP error response uses the standard envelope emitted by `baukit-http`
and parsed by `@baukit/api-runtime`:

```json
{
  "error": {
    "code": "product_profile_erasure_failed",
    "message": "The product profile could not be erased",
    "requestId": "...",
    "details": {}
  }
}
```

The minimum stable product code set is:

| Code | Meaning |
| --- | --- |
| `erasure_idempotency_key_invalid` | The required key is missing, repeated or malformed. |
| `profile_erased` | This session cannot access product data or create a profile after erasure. |
| `unauthenticated` | A valid authenticated principal is required. |
| `permission_denied` | The principal may not erase the addressed profile. |
| `erasure_operation_not_found` | The receipt is unknown or is not visible to this principal. |
| `product_profile_erasure_failed` | Authoritative erasure definitively failed without a success result. |
| `erasure_operation_failed` | An accepted asynchronous erasure reached a terminal failure. |

Codes are stable snake_case values. `message` is safe fallback copy, `details` is
a JSON object with safe structured values, and `requestId` connects the response
to internal diagnostics. Clients localize `code` plus `details` and use `message`
only as a fallback. Internal causes and processor payloads never cross the API.
Products document these responses in OpenAPI.

A transport timeout, including a `request_timeout` response when the server
cannot prove rollback, remains ambiguous. The client reconciles it with the same
idempotency key or the status endpoint. It does not translate a transport error
into `product_profile_erasure_failed` on its own.

## 4. Mandatory deletion inventory

Every product maintains an inventory that answers how and when each class is
removed:

- relational rows and soft-delete tombstones;
- outbox, inbox, retry, and scheduled job payloads;
- object storage and generated exports;
- device partitions, caches, files, and identity registry entries;
- push registrations and external integration credentials;
- analytics deletion or a documented retention policy;
- backups and the point at which natural expiry removes the data;
- the identity-provider account and sessions, removed by the identity deletion
  job in delete mode or kept in retain mode because other apps share the account.

One table gains rows through the erasure. `baukit_auth_erased_sessions` keeps two random ids, the SHA-256 of the
random secret and the expiry of each browser session that ended, and no subject. A browser learns from it
that its local data has to go. The rows go at the next sign-out or sign-in of that browser. Otherwise the purge
of `baukit-auth` deletes them after the idle end or the absolute end of the session, whichever is first.

The confirmation UI and receipt use this inventory to make accurate claims.
Asynchronous processors include their expected completion or retention period.
Backup entries state the maximum time until expiry and whether restored backups
reapply erasure records before serving data.

## 5. Backend conformance

Each product maintains an owned-resource registry. Its entries follow the
`OwnedResourceCheck` struct: `name: &'static str`, `count_sql: &'static str`, and
`cleanup: CleanupKind`. The enum variants are `Cascade`, `Explicit`, and
`AsyncProcessor`. `Cascade` declares database cascade deletion, `Explicit`
declares deletion in product erasure code, and `AsyncProcessor` declares deletion
by a registered background processor. The main harness passes each entry to the
product adapter. It does not execute `count_sql` itself.

Products implement `ProductProfileErasureAdapter` with these methods:
`seed_user_owned_resource_graph`, `owned_resource_count`,
`erase_product_profile`, and `registered_background_job_count`. An adapter may
also return a non-empty `unseeded_resource_reason` when its fixture cannot create
a row for one `Cascade` or `Explicit` entry. The adapter error type must implement
`Error + Send + Sync + 'static`; its message is not included in harness output.

`check_product_profile_erasure_conformance(adapter, subject, resources)` returns
`Result<(), ErasureConformanceError>`. It reports an empty subject or registry,
empty resource names, duplicate resource names, empty count SQL, and count SQL
without the `$1` subject binding as violations. It then seeds once and counts
every registered resource and the aggregate registered-background-job count
before erasure. Every `Cascade` and `Explicit` entry must have at least one row
unless the adapter supplies its reason, and at least one registered resource
must be nonzero. The harness then invokes erasure and checks every resource and
the aggregate registered-background-job count for zero. It invokes erasure a
second time and checks the same counts again. The repeated invocation tests that
the adapter is safe to call twice. `ErasureConformanceError.violations()` exposes
the bounded violation strings. If an asynchronous processor must finish before
zero can be observed, the product adapter waits or polls inside
`erase_product_profile`; the harness has no processor-status or waiting API.

The product-owned graph includes relational descendants, tombstones, jobs, and
each registered resource class. A sampled happy-path graph is not sufficient if
the registry omits a user-owned resource class.

With the `sqlx-postgres` feature,
`audit_user_root_foreign_keys(pool, user_root_table, resources)` inspects direct
foreign keys to the product's user root and returns
`Result<Vec<ForeignKeyDeleteMismatch>, sqlx::Error>`. A registry entry declared
`Cascade` must use `ON DELETE CASCADE`. An unregistered direct reference is also
treated as `Cascade`, so a non-cascading action is returned as a mismatch.
Entries declared `Explicit` or `AsyncProcessor` are accepted with any database
delete action. Each mismatch contains `constraint_name`, schema-qualified
`referencing_table`, `actual_delete_action`, and `declared_cleanup`.

Resources without a direct foreign key, including job payloads and external
systems, remain mandatory registry entries and cannot be discovered by this
audit alone.

Conformance runs with isolated test identities and reports resource names and
counts only. Failure output and database diagnostics must not print inserted user
content, credentials, request bodies, or processor payloads.

Products using delete mode also implement `IdentityErasureAdapter` and run
`check_identity_erasure_conformance(adapter, routes, subject, foreign_subject)`
through their real authenticated endpoint and registered worker wiring. The
adapter's `request` sends each `IdentityErasureRequest` (method, path and
optional `Idempotency-Key`) through the product router. `routes` is an
`IdentityErasureRoutes` value; `IdentityErasureRoutes::default()` is the
template's `DELETE /me`, `GET /me/erasures/{operation}` and `GET /me`. A product
that erases elsewhere, such as `POST /v1/me/erasure`, passes its own routes.
The helper still expects the receipt bodies and status codes described above. It injects one provider failure, checks that
product rows are erased while the receipt and job remain pending, verifies
replay and a key that another subject used, rejects fenced profile resolution, runs the worker,
and checks completed replay plus the absence of every raw-subject location.
Use `FakeIdentityAccountDeleter` for the provider; its calls and scripted errors
are test observations, never log fields.

Products using retain mode test their authenticated endpoint against real
PostgreSQL. Verify product deletion, a completed receipt and timestamp, the
subject fence, same-key replay and conflict, and the absence of identity
deletion jobs. Fenced profile resolution and a second key for the same subject
must fail with `profile_erased` for an old or missing login time. A login strictly
after the fence must create a new profile only after all operations complete.

Analytics deletion is separate external work. Include analytics deletion or a
documented retention policy in the inventory and follow the
[analytics privacy contract](./analytics-privacy-contract.md). Completing the
identity job alone does not prove that analytics, object storage or exports have
been removed. Register those processors durably before accepting erasure, and
make completion copy reflect their state.

## 6. Acceptance checks

- Pre-server hook failure produces a warning and does not block the authoritative
  request.
- Confirmed server failure preserves the session and local partition.
- Timeout and lost-response cases reuse the idempotency key and reconcile before
  any local deletion.
- Immediate success and asynchronous success erase the local partition, remove
  its registry entry, and attempt sign-out in the required order.
- Local deletion and sign-out failures remain distinguishable in the result.
- Repeated requests return the same receipt and terminal result.
- Confirmation copy states whether the identity-provider account and sessions
  will be deleted or retained. In retain mode, it also explains that the same
  account can create a fresh, empty profile after completion and a new login. Pending copy describes
  outstanding provider or other processor work.
- The deletion inventory addresses all eight classes, records `not applicable`
  where needed, and the conformance graph reaches zero for every registered
  resource.
- Direct user-root foreign keys declared `Cascade`, and unregistered direct
  foreign keys, fail the schema audit unless their database action is
  `ON DELETE CASCADE`.
- Tests and logs contain no user content or credentials.

## 7. Adopting this in an existing product

- Add `baukit-erasure` and migrate the existing receipt table to the shared
  operation store. Preserve receipt IDs, replay responses and identity ownership
  during migration. Apply the required job failure trigger after the jobs schema. Copy
  the re-onboarding migration after 0001 erasure.
- Move all owned-row and owned-job deletion into `ProductErasure`. Include API
  token deletion and every entry in the product's inventory.
- Add fence checks to authenticated requests. Lock and check the fence inside
  subject resolution before inserting a profile.
- Choose `IdentityRetention::Retain` for a shared provider account, or configure
  `IdentityRetention::Delete` to remove the provider account too.
- In delete mode, register `IdentityDeletionHandler` with the durable worker.
  Alert on failed operations and provide a repair-and-rerun procedure that
  retains their jobs.
- Configure a permanent keyed-hash secret in both modes. In Keycloak delete
  mode, configure the confidential admin client and grant and reconcile its
  service account's `manage-users` role.
- Expose the 200/202 DELETE receipt and subject-authorized status endpoint.
  Keep the same idempotency key across ambiguous responses.
- Match UI copy to the chosen retention mode. Show pending work honestly and
  run the mode's erasure checks through the product's actual router.

## Client fence handling

The backend returns HTTP 401 with the standard envelope
`{ "error": { "code": "profile_erased", "message": "The profile has been erased", "requestId": "...", "details": {} } }`
when a session fails its subject fence. `@baukit/api-runtime` calls
`onProfileErased` once for that response, skips `onUnauthorized` and
`onUnauthorizedExhausted`, and rejects
with an `ApiError` whose code is `profile_erased`. The response body remains
available to the handler. Handler failures do not replace the API error. The option needs
`sessionSubject`, so that a late answer for one account never ends the session of another. The handler
ends the session before it does anything else.

When the refused request may belong to another profile than the current one, for example because its account
signed out or the next one signed in while it was open, `onOtherProfileErased` runs instead. It gets the same
context and keeps the session. The templates pass it to `handleAccountErased`, so the data of the erased
profile goes and the open partition stays. With an opaque token nothing is deleted.

Authenticated templates call `clearSession({ reason: 'profile_erased', erased })`. `erased` names the
profile and the account of the refused request.
The session-expired listener calls `ScopedPersistenceLifecycle.handleProfileErased(subject)`
to block local access, erase the partition of the erased profile, and remove its registry
entry. After a restart no profile is confirmed. `handleAccountErased(erased)` then finds the partition by
the account of the refused token. Another tab gets `erased` with the broadcast and erases only that profile. The lifecycle keeps that context after token clearing closes the store.
Web shows its signed-out page; mobile's auth guard
shows its sign-in screen. OIDC forces fresh authentication on the next login.
The deletion client keeps its receipt reconciliation flow and local erasure order.

Generated backends use delete mode, which removes the identity account. Products
that keep that account and allow re-onboarding after fresh authentication must
key local partitions by the server profile ID returned by `/me`, not the auth
subject. A new profile ID keeps data and pending mutations from the erased
profile out of the new profile, including on a device that missed the erasure.
Recheck that same profile ID before sync adoption or an outbox push.

A partition on a device that never sees `profile_erased` remains on that device's
disk until the product cleans up partitions of unknown profiles, with
`listSignedOutPartitions`, `deleteSignedOutPartition` and `purgeSignedOutPartitions`.
`LocalDataRetention` only names logout policies.
See the [local-data ownership contract](./local-data-ownership-contract.md).
