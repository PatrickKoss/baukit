# Authenticated local-data ownership contract

**Status:** Contract and provider-neutral helpers shipped in `@baukit/data-contracts`.
**Applies to:** Every authenticated product that persists user-scoped data on a device.
**Related:** [offline readiness](./offline-readiness-contract.md) and [analytics identity](./analytics-privacy-contract.md).

This is a security boundary. A sync-time identity check alone is insufficient: the wrong account must not be able to read or mutate another account's local partition before sync starts.

## 1. Partition identity

- The partition key is the server profile ID confirmed by `/me`. It stays immutable for that profile and changes when erasure is followed by re-onboarding. Products that keep the identity account must not use the OIDC `sub`: the same subject can own a new profile. Email, display name, analytics IDs, and mutable user IDs are not partition keys.
- Combine the profile ID with a stable application namespace using an unambiguous canonical encoding, then derive a deterministic, collision-resistant store name with a one-way digest. The resulting SQLite, IndexedDB, cache, or filesystem name must not disclose the profile ID.
- Keep the profile-to-store mapping in a versioned registry outside the domain database. Serialize registry reads and writes so concurrent account selection cannot claim one store twice.
- Treat an empty profile ID, an invalid digest result, an unsupported registry version, and inconsistent ownership metadata as blocking initialization failures. Never fall back to a shared store.
- Damaged registry data blocks too, unless `repairDamagedRegistry` is set. The repair gives only the signed-in account an entry, with its derived store name. It never lists, opens or deletes the partition of another account.

The backend maps a validated OIDC subject to its current profile ID. The client confirms that mapping before opening storage. Data-contracts names the partition key `subject`; products pass the profile ID to that parameter. Product schemas and repository types remain product code.

## 2. Identity transition

On login, logout, token-subject change, or account switch, perform this order:

1. Unmount user-scoped repositories and stop sync/query work.
2. Close the active database and wait for closure before opening another partition.
3. Reset all user-scoped in-memory state, including sync status, pending mutation views, query caches, locale/theme preferences, and analytics identity.
4. Resolve and validate the registry entry for the new profile ID.
5. Open the partition and complete migrations and local hydration.
6. Mount product repositories only after the partition is ready and still belongs to the active profile ID.
7. Before adopting a server identity or pushing pending mutations, recheck that the server-confirmed profile ID matches the active partition key. On mismatch, stop sync and enter a blocking identity-mismatch state.

Late work from a previous partition must be cancelled or ignored. UI below the repository provider must not render against a stale handle while initialization is pending or blocked.

## 3. Logout retention

Every product must choose and document one policy per data class:

- `retain`: close the partition but keep it for a later login by the same profile ID;
- `delete`: close it, remove its data and active registry entry, and surface deletion failure honestly; or
- `quarantine`: make it unavailable to normal mounting until an explicit recovery or deletion flow.

Logout always performs the close and in-memory reset regardless of retention. Retention never permits a different profile to mount the partition.

Copies of files that a phone app shared or picked are account data too. They go on a logout under every
policy, when another account opens and with an erasure. `@baukit/data-contracts/shared-files-expo` does this.

## 4. Product-profile erasure

The identity-scoped persistence lifecycle supports explicit erasure of the active
partition after authoritative server success. Construct
`ScopedPersistenceLifecycle` with an `erase({ subject, storeName })` hook, then
call `eraseActivePartition()` inside the product-profile sequence's
`eraseLocalPartition` adapter. That adapter returns `Promise<void>`, so it must
also decide whether the lifecycle's `false` result is an expected no-op or a
local cleanup failure. The lifecycle method immediately hides a ready partition
and publishes `signed-out`, then runs the serialized transition: mark the account as
erased, close the store, reset user-scoped memory, call `erase`, and remove the registry mapping. It
resolves `true` after those steps finish. With no ready partition it resolves
`false`; with a ready partition but no configured `erase` hook it rejects.

If close, reset, or physical deletion fails, the registry entry remains. Registry
removal is the final step and its failure is returned to the caller. The exported
`removeScopedPersistenceRegistryEntry({ namespace, subject, registry })` performs
that locked removal directly and resolves `true` when it removes an entry or
`false` when no matching entry exists. Products use these APIs rather than read,
parse, edit, or rewrite the serialized registry JSON themselves.

Auth integration must pass the session-expired reason to local-data cleanup.
For `profile_erased`, call `handleProfileErased(subject)` to close and erase the partition of
`subject` and remove its registry entry. The lifecycle finds it after `clear()` or
`handleSessionExpired(subject)`, so token clearing can close storage before the erasure reason
arrives. It also finds a partition that is still opening or that only an earlier start opened. The state has reason
`profile-erased` and `cleanup: 'pending'` while the transition is queued or running.
It becomes `cleanup: 'complete'` after erasure or when this device has no partition of `subject`.
If closing or erasing fails, or no erase hook is configured, it becomes
`cleanup: 'failed'` and keeps the cleanup error and registry entry. Otherwise,
`error` holds the generic sign-in reminder. Show cleanup-failure alerts only for
`cleanup === 'failed'`. Selecting the erased subject again preserves the cleanup
outcome and error. The registry entry is marked before the deletion, so the next start
finishes one that failed or was cut off. When the registry cannot be read or written, or does not
answer within 5 seconds, the deletion still runs and `cleanup` is `failed`. The same limit holds for the
erasure marker. An unreadable marker stops no deletion, but no partition opens until it can be read. Other expiry reasons only close and block.

`useSessionPersistence` calls these methods. Pass it two more values so that it erases the right partition:

- `account` is the account of the token that confirmed `profileId`. Read it with
  `unverifiedTokenAccount(token)` from `@baukit/api-runtime`. The registry entry then keeps a digest of
  the issuer and the subject, the token's `iat`, the end of its signature and the end of its `sid`.
- `erased` is what the session event says about the refused request: the `profileId` it started with
  and the `account` of the refused token.

With `erased`, the hook erases the named profile, also when the app was restarted and has no confirmed
profile. `handleAccountErased(erased)` on the lifecycle decides which partition that is:

- It never touches the partition that is selected. When the `profileId` names it, that partition goes
  as soon as it closes, unless a newer token confirmed it. The registry entry keeps the refused token's
  account digest, time and ID until then. It gets them at the call, also while another transition runs. When
  the app ends first, the next start applies the same rule. It never touches one whose owner is unknown or
  another account. An older refused token never erases the partition of a newer confirmation.
- When the request started with a confirmed profile, it looks only at the partition of that profile.
- When no profile was confirmed, the refused token must be newer than the confirming one, or be the same
  token. `iat` counts whole seconds, so another token of the same second erases nothing, unless the running
  app confirmed the profile with it. When both tokens
  have a `sid`, they must name the same session, because an older session can still renew its token after
  a new profile was confirmed.
- A token without `iss`, `sub` or `iat`, and an opaque token, name no account. The partition stays.

It resolves `erased`, `waits-for-close`, `kept` or `not-found`. A wrong `profileId` gives `not-found` and
deletes nothing.

When this deletion fails, the method rejects and the state is `profile-erased` with `cleanup: 'failed'`,
unless another profile is selected by then. The next transition or start tries again.

A partition of another account that can't be deleted does not make the call reject. The lifecycle lists
it in `failedErasures`, each entry with the `subject`, the `error` and `dataDeleted`, and tells the
listeners of `subscribe` when an entry comes or goes. `dataDeleted: true` means that the data is gone and
only the registry entry or the erasure marker is left.

Pass the sign-in client as `client` as well. The hook then starts the erasure at the `profile_erased` event.
Without it, the hook sees only what React renders, and a session that arrives before that hides the event.
The erased data then stays on the device.

Pass an `ErasedProfileReports` as `otherErasures`, and report to it from `onOtherProfileErased` of
`@baukit/api-runtime`. In a browser, also report from `onOtherProfileErased` of `BrowserSessionClient`, which
names a profile that another tab erased before this tab signed in the next account. The hook then deletes the
data of an account whose refusal or erasure arrives after it left. The session and the open partition stay. A report that waits for the hook is only in memory, so the end of the
app loses it. One that waits for a partition to close is in the registry entry.

Without `erased`, `profile_erased` erases the last profile that was confirmed while the app runs, whoever
the refused request belonged to. That is the behaviour of products that don't pass it yet.

**Accounts that were erased before the product passed `account` keep their partition**, because their
registry entry has no owner. So does an entry whose digest could not be computed. The next confirmed
profile request adds the owner. `purgeSignedOutPartitions` is the way to remove the others.

An entry has one owner, the login that confirmed the profile last. Leave `account` out in these cases, and
rely on the purge:

- The product lets one profile have several linked logins, or moves a login from one profile to another.
- The access token has no `sid` and the provider lets an old session renew after a newer sign-in. Clerk
  does that in its multi-session mode, and a Clerk JWT template has no `sid` unless you add it.

A device that never receives `profile_erased` retains the old partition on disk.
A new profile ID prevents that partition's data and outbox from being adopted,
but physical removal needs a product cleanup policy.
`LocalDataRetention` is a policy type, not an automatic cleanup service. The
registry retains entries for other IDs. The product calls
`purgeSignedOutPartitions({ unusedForMs })` on the lifecycle with its own age, or
`deleteSignedOutPartition(subject)` when a person asks for it. Removing a registry
entry alone does not delete its database.

Refused rows from a pull are personal data. They live in the partition's own database, so erasure and purge
delete them with it. They don't count as unsent changes and keep no partition alive.

Data of a signed-out account with unsent changes is never deleted without asking
the person. `deleteSignedOutPartition` refuses until the caller passes
`discardUnsentChanges: true`, and the purge always keeps such a partition. Both
also keep a partition whose unsent changes cannot be counted and report the cause.
Both report `deleted` with an `entryError` when the data is gone but its registry entry
could not be removed. Show that as deleted. A later purge removes the entry.
The selected account is never a candidate.

There is one exception. When the server confirmed that it deleted the account and the app stopped
before the local data was gone, the next start deletes that partition with its unsent changes. The
durable erasure marker tells it which one. Without the server's answer the partition stays until the
server answers a request of that account or a person deletes the data on the signed-out page. See the
[erasure contract](product-profile-erasure-contract.md).

## 5. Import safety

Treat every import file as untrusted input, even when the product created the export. Read a bounded
string or byte array, check its byte length before decoding, and stop row iteration as soon as it
exceeds the product's row limit. Apply a product-defined field allowlist before row decoding. Check
strings inside allowed fields against the product's byte limit so a nested object cannot bypass the
same bound used by a top-level field.

An import has two phases. Preparation decodes the product envelope, validates rows, and builds a
preview plan without receiving a write adapter. Commit passes that plan to one product transaction.
The product must not advance a cursor, publish a sync state, or request sync until the transaction
commits. A failed write rolls back the complete plan and leaves those states unchanged.

`@baukit/data-contracts/import-envelope` supplies `prepareImportEnvelope` and
`commitImportEnvelope`. The product supplies the envelope decoder, field allowlist, row decoder,
preview planner, transaction adapter, and post-commit callback. Schema versions, entities,
required fields, duplicate-ID handling, tombstone policy, conflict policy, provenance, deletion
order, and user copy remain product code. Source ownership, revision, and dirty-state fields should
usually be absent from the allowlist. The transaction should assign the active partition's
ownership and local sync metadata instead.

Do not log rejected source text, field values, or decoder errors that contain file content. Release
the source and prepared plan when the screen closes or the active identity changes. A preview can
become stale while another write runs, so the product must enforce its conflict policy again inside
the commit transaction.

Migration is additive. A product can first wrap its current parser and preview planner, then move
its existing write loop behind `commitImportEnvelope`. No file format, schema version, or storage
migration is required.

## 6. Shipped helper shape

`@baukit/data-contracts` exports these provider-neutral seams:

```ts
type LocalDataRetention = "retain" | "delete" | "quarantine";

interface ScopedPersistenceRegistryStore {
  read(): Promise<string | null>;
  write(serialized: string): Promise<void>;
  compareAndSet?(expected: string | null, next: string): Promise<boolean>;
  withLock<TResult>(operation: () => Promise<TResult>): Promise<TResult>;
  setAside?(): Promise<void>;
}

type ScopedPersistenceDigest = (value: string) => Promise<string>;

interface ResolveScopedStoreOptions {
  namespace: string;
  subject: string;
  registry: ScopedPersistenceRegistryStore;
  digest?: ScopedPersistenceDigest;
}

declare function deriveScopedStoreName(
  namespace: string,
  subject: string,
  digest?: ScopedPersistenceDigest,
): Promise<string>;
declare function resolveScopedStore(
  options: ResolveScopedStoreOptions,
): Promise<{ storeName: string }>;

declare class PersistenceIdentityMismatchError extends Error {
  readonly code: "persistence_identity_mismatch";
}

declare class PersistenceRegistryDamagedError extends Error {
  readonly code: "persistence_registry_damaged";
}
```

Other production exports used by this contract include
`InMemoryScopedPersistenceRegistryStore`, `ScopedPersistenceLifecycle`,
`removeScopedPersistenceRegistryEntry`,
`recheckServerSubjectBeforeSyncAdoption`, and
`isPersistenceIdentityMismatchError`. The lifecycle state statuses are
`signed-out`, `initializing`, `ready`, and `blocked`. Blocked reasons are
`identity-mismatch`, `registry-damaged`, `initialization-failed`, `unfinished-erasure-failed`,
`account-erasure-failed`, `session-expired`, and `profile-erased`. The two `-erasure-failed` states name the
`subject` whose partition could not be deleted. Only `profile-erased` states have a `cleanup` field with values
`pending`, `complete`, or `failed`. The lifecycle hides an old handle immediately,
waits for close and user-memory reset, and publishes the new partition only after
the injected open/migrate/hydrate hook finishes. Product auth integration calls
`handleProfileErased(subject)` for `profile_erased` of a known profile, and
`handleAccountErased(erased)` when only the refused token is known. Other terminal expiry reasons call
`handleSessionExpired(subject)` directly. That method closes and blocks; it does not
erase retained data.

`replaceDamaged(subject)` deletes the store of the blocked profile with the `deleteDamagedStore` hook and opens an
empty one. It keeps the registry entry. It deletes nothing unless a failed `open` hook of this profile blocks the
lifecycle when the call runs, and a full disk does not count. Call it only after the person agreed to lose the data.

While another profile is selected or opens, `handleProfileErased(subject)` deletes the partition of `subject` in
the background. The open partition, the state and the user memory stay as they are. The call resolves when the
data is gone or this device never had it. When the deletion fails, or the registry cannot be read, it rejects.
`failedErasures` then lists it, the state does not change, and the next transition tries again. When
`resolveStore` fails, there is no store name to try again with, so the call only rejects.

The adapter-parameterized `describeScopedPersistenceContract` Vitest suite is
exported from the test-only `@baukit/data-contracts/vitest` subpath, not the
production entry point. Its adapter passes `open`, `erase` and `remaining`, so the suite
also proves that a deleted account leaves nothing on the device and that other accounts
keep their data.

Browser and Node runtimes use `globalThis.crypto.subtle` for SHA-256. React
Native must install a compatible Web Crypto polyfill before using the default
digest or inject `ScopedPersistenceDigest`; the generated Expo composition uses
`expo-crypto`. The injected registry store should be backed by SecureStore,
localStorage, or an equivalent key/value service outside the domain database.
All callers sharing a registry must share one registry-store instance so the
in-process registry queue can serialize access. Cross-process products need their
backing store to provide the corresponding exclusive-write guarantee.

These seams have no dependency on React, OIDC SDKs, database adapters, product
user IDs, or product schemas. One store name may belong to only one registry
entry, including across namespaces.

## 7. Acceptance checks

- E signs in, writes records and pending mutations, signs out; F signs in and can neither read nor modify E's data; E returns and sees only E's original data and pending mutations.
- E→F→E waits for close before each open and resets every named in-memory store and query/analytics identity.
- Web and native adapters pass the same transition suite, including an offline account switch.
- Without `repairDamagedRegistry`, corrupt, truncated, unknown-version, and semantically inconsistent registries fail closed without opening any domain store.
- Product repositories remain unmounted until migration and hydration succeed.
- A server-subject mismatch blocks sync adoption and leaves local data unchanged.
- Retain, delete, or quarantine behavior is tested for the product's declared logout policy.
- Signed-out partitions with unsent or unreadable changes survive a purge and an unconfirmed
  deletion. A confirmed deletion leaves no database, file or registry entry of that account and
  leaves every other account unchanged.
- Active-partition erasure closes and resets before physical deletion, removes
  the matching registry entry only after deletion succeeds, and returns local
  deletion or registry failures to the caller.
- Import preparation rejects unsupported fields and configured limits without writing. A halfway
  commit failure leaves all rows, cursors, and sync state unchanged. A successful commit advances
  cursor or sync state only after every row is durable.
