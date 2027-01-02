# @baukit/data-contracts

## Unreleased

## 0.56.0

### Minor Changes

- Release the coordinated baukit 0.56.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/api-runtime@0.56.0
  - @baukit/async@0.56.0

## 0.55.0

### Breaking

- `ScopedPersistenceRegistryStore.withLock` is required.
- The storage passed to `WebStorageScopedPersistenceRegistryStore` also needs `removeItem`. `localStorage` has it.

### Added

- `accountStores` takes one list of all stores that belong to an account and returns the `resetUserScopedState` and `erase` hooks. Each store has to say what happens after a sign-out and after an erasure. All stores run, also after one of them failed.
- `KeyValueScopedPersistenceRegistryStore` over any storage with `get`, `set` and `delete`, `repairDamagedRegistry` (`DamagedRegistryRepair`), `replaceDamaged` (`ReplaceDamagedResult`) with the `deleteDamagedStore` hook, and optional `dropAside` on `ScopedPersistenceRegistryStore`.

### Changed

- A damaged registry reports `registry-damaged` instead of `identity-mismatch`. Failed erasures report `unfinished-erasure-failed` or `account-erasure-failed` with the subject.

### Fixed

- `eraseActivePartition` marks the account as erased before the reset, so the next transition finishes an erasure that a failed reset or deletion stopped. Call it only after the server erased the account, as before.
- An account that stays open for more than 30 days is no longer purged as unused.
- The `<key>.damaged` copy of a damaged account list is deleted on the next account deletion on the device, or by `purgeSignedOutPartitions` once the repair is older than `unusedForMs`. A failed deletion goes to `repairDamagedRegistry.report` and the next purge retries it.

### Minor Changes

- Release the coordinated baukit 0.55.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/api-runtime@0.55.0
  - @baukit/async@0.55.0

## 0.54.0

### Breaking

- `ProfileErasureMarkerStore` replaces `mark(subject)` and `isMarked` with `mark(subject, stage)` and `stageOf(subject)`, where stage is `'asked'` or `'confirmed'` (an old mark reads as `'asked'`). Local data is deleted only after the server confirms the erasure.
- `SessionPersistence` requires `hasUnansweredErasure` and `deleteUnansweredErasures`.

### Added

- `StoredProfileErasureMarkers`, `InMemoryProfileErasureMarkers`, `profileConfirmed`, `hasUnansweredErasure`, `deleteUnansweredErasures`, `unansweredErasures` and `confirmProfileExists`.

### Fixed

- `StoredProfileErasureMarkers` writes the marks of one account one after another, so a concurrent `'asked'` mark no longer replaces `'confirmed'`.

### Minor Changes

- Release the coordinated baukit 0.54.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/api-runtime@0.54.0
  - @baukit/async@0.54.0

## 0.53.0

### Added

- `@baukit/data-contracts/shared-files-expo` owns the file copies that a phone app makes when it shares or picks a file. `share` keeps the copy on Android, where the receiving app can read it later. `readPicked` deletes a picked copy also when reading fails. `removeLeftovers`, `openAccount`, `removeAll` and `eraseAccount` clear the copies at the start, for another account, on a sign-out and with an erasure. `@baukit/data-contracts/shared-files` holds the rules without Expo.
- `accountLeftovers` from `@baukit/data-contracts/testing` lists what an erased account left on the device: entries that name the account, and keys that no list of device keys allows. It reads localStorage, AsyncStorage, their fakes and pairs of a key and a value.
- `applyPulledRows` keeps a pulled row that the app refuses and goes on with the page. It tries the page in one attempt first, so `applyRow` can get the same row more than once. `RefusedRowStore` holds the rows, `countRefusedRows` counts them and tells rows that need a newer app (`needsUpdate`) from rows that wait for other data (`waiting`), and `hasExpiredRefusedRows` says when a full resync is due after 90 days.
- `RecordStore.putMany` and `deleteMany` write or delete many records, all or nothing. `list` takes a `prefix` of the ID. `describeRecordStoreContract` and `describeTransactionalStorageContract` check them, and `checkStorageDifferential` runs them against the memory store.
- `encodeRecordCursor` and `decodeRecordCursor` make and read the cursors of `RecordStore.list` for custom storage adapters.

### Changed

- **Breaking:** `RecordStore` has `putMany` and `deleteMany`, `PageOptions` has `prefix`, and `MAX_PAGE_SIZE` is 1,000 instead of 100. Custom storage adapters implement all of it and accept the larger page.
- **Breaking:** `StorageTransaction` has `refusedRows` and `ReentrantStorageTransaction` has `attempt`. Custom storage adapters implement both.

### Fixed

- The README sample for a full resync in one transaction takes a newer server row also when the device has a rejection record for that row. It says to load a store that has rows but no cursor with the swap. If your app copied the sample, make the same change.
- A report that a profile is erased while its partition is open now survives the end of the app. The registry entry keeps the refused token's account digest, time and ID, and the next start or close deletes the partition. A newer token that confirms the profile takes the report back. Before, the report was only in memory, and the data stayed on the device until `purgeSignedOutPartitions`.
- A refused token without a profile ID deletes the partition also when the running app confirmed the profile with that token and another tab confirmed it with another token of the same second. Before, the data stayed.
- `handleProfileErased` and `handleAccountErased` record the erasure in the registry at the call. Before, the record waited until the running `selectSubject` or `clear` was done. When the app ended before that, the data stayed on the device, also after later starts. A newer token that confirms the profile still takes the report of `handleAccountErased` back.

### Minor Changes

- Release the coordinated baukit 0.53.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/api-runtime@0.53.0
  - @baukit/async@0.53.0

## 0.52.0

### Fixed

- `useSessionPersistence` deletes the data of an account that a `profile_erased` event named without a
  profile ID also when React renders another end instead, for example a sign-out from another tab. The data
  of the open profile could stay on the device before. All such reports before one render count.
- `handleProfileErased` deletes the data of the profile also when its partition is still opening, or when only an earlier start of the app opened it. Before, it reported `cleanup: 'complete'` and the data stayed. When the registry cannot be read, the call rejects and `cleanup` is `failed`. With a custom `resolveStore` it asks that hook for the store name.
- `handleProfileErased` deletes the data of the profile also while another one is selected or opens. The open partition, the state and the user memory stay as they are. Before, the call resolved and did nothing, so `eraseProductProfile` cleared its marker and the data stayed. It now rejects when the deletion fails. `failedErasures` lists it, and the next transition tries again.
- `handleAccountErased` with a `profileId` deletes the partition of that profile also when it is still selected at that moment, as soon as it closes. Before, the call did nothing, and the data of an account that was just signing out stayed. The same retry covers a registry that could not be written while another account was open.
- `recheckServerSubjectBeforeSyncAdoption` works with a `signal` on a phone. Before, it threw a `TypeError`, because React Native has no `signal.throwIfAborted`. An abort rejects with the `NetworkError` of `@baukit/api-runtime` with `aborted: true`, where the web had an `AbortError` before.
- When the identity moves while `adopt` runs, the recheck rejects with `PersistenceIdentityMismatchError` also when the aborted request reports only an abort. The error of the request is its `cause`. Before, the caller on a phone saw the abort and did not close the local data.
- The package now loads `@baukit/api-runtime` at run time, before only its types.

### Changed

- `handleAccountErased` resolves with an `AccountErasure`: `erased`, `waits-for-close`, `kept` or `not-found`. Before, it resolved nothing. A function typed `void | Promise<void>` has to `await` the call instead of returning it.

### Added

- `ErasedProfileReports` and the option `otherErasures` of `useSessionPersistence`. Reported profiles lose their local data while the open partition and the session stay. Connect it to `onOtherProfileErased` of `@baukit/api-runtime`.
- `useSessionPersistence` takes the optional `client`, a sign-in client with `subscribeSessionExpired`. A `profile_erased` event with `erased` then deletes the data of that profile at once, also when the next session arrives before React renders the end.
- The transaction contract suite in `@baukit/data-contracts/vitest` has seven new cases: writes that run at once, a context used after its transaction ended, calls from outside the callback, and calls on the store after a failed transaction.

### Minor Changes

- Release the coordinated baukit 0.52.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/api-runtime@0.52.0
  - @baukit/async@0.52.0

## 0.51.4

### Fixed

- `profile_erased` deletes the local data of the account it names, also after a restart. Before, it could delete the data of the account that was signed in earlier, and after a restart it deleted nothing. Pass `account: unverifiedTokenAccount(accessToken)` and `erased: event.erased` to `useSessionPersistence`. Leave `account` out when one profile has several logins, when a login can move to another profile, or when tokens have no `sid` and an old session can renew them after a newer sign-in. A Clerk JWT template has no `sid` unless you add it. Without `erased`, the hook erases the last confirmed profile as before.
- A deletion after `profile_erased` that failed or was cut off by the end of the app is finished on the next start. A registry that cannot be read or written does not stop the deletion. `cleanup` is then `failed`.
- A registry write that never returns no longer blocks closing and deleting the local data. The lifecycle waits at most 5 seconds for each registry call.
- The same limit holds for `isMarked` and `clear` of an `erasureMarker`. Before, a marker store that never answered blocked every later transition, and the sign-out after an account deletion. A marker that cannot be read keeps the partition closed: `selectSubject` rejects, and the next call reads it again. It no longer stops a deletion that the person or the server asked for.

### Changed

- `deleteSignedOutPartition` rejects only when the data could not be deleted. When the data is gone and its registry entry stayed, it resolves `{ status: 'deleted', entryError }`. `purgeSignedOutPartitions` lists such a partition under `deleted` with `entryError`, no longer as `delete-failed`. A later deletion or purge removes the entry.
- Accounts erased before the product passed `account` keep their partition until `purgeSignedOutPartitions` removes them. The registry format stays readable for older versions.
- The package depends on `@baukit/api-runtime`, for types only. A workspace that installs Baukit packages from local files needs an override for it next to the one for `@baukit/async`.

### Added

- `failedErasures` on `ScopedPersistenceLifecycle` lists partitions of other accounts that could not be deleted, with `subject`, `error` and `dataDeleted`. `dataDeleted: true` means that only the registry entry or the erasure marker is left. `handleAccountErased` rejects only for the account it was called with. `subscribe` listeners hear when an entry comes or goes.
- `handleAccountErased(erased)` on `ScopedPersistenceLifecycle`, and the `account` argument of `selectSubject`. When its deletion fails it rejects and the state is `profile-erased` with `cleanup: 'failed'`, unless another profile is selected.

### Patch Changes

- Release the coordinated baukit 0.51.4 train.
- Updated dependencies
  - @baukit/api-runtime@0.51.4
  - @baukit/async@0.51.4

## 0.51.3

### Patch Changes

- Release the coordinated baukit 0.51.3 train.
- Updated dependencies
  - @baukit/async@0.51.3

## 0.51.2

### Patch Changes

- Release the coordinated baukit 0.51.2 train.
- Updated dependencies
  - @baukit/async@0.51.2

## 0.51.1

### Patch Changes

- Release the coordinated baukit 0.51.1 train.
- Updated dependencies
  - @baukit/async@0.51.1

## 0.51.0

### Minor Changes

- Release the coordinated baukit 0.51.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.51.0

## 0.50.0

### Minor Changes

- Release the coordinated baukit 0.50.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.50.0

## 0.49.3

### Patch Changes

- Release the coordinated baukit 0.49.3 train.
- Updated dependencies
  - @baukit/async@0.49.3

## 0.49.2

### Patch Changes

- Release the coordinated baukit 0.49.2 train.
- Updated dependencies
  - @baukit/async@0.49.2

## 0.49.1

### Patch Changes

- Release the coordinated baukit 0.49.1 train.
- Updated dependencies
  - @baukit/async@0.49.1

## 0.49.0

### Minor Changes

- Release the coordinated baukit 0.49.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.49.0

## 0.48.0

### Minor Changes

- Release the coordinated baukit 0.48.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.48.0

## 0.47.1

### Patch Changes

- Release the coordinated baukit 0.47.1 train.
- Updated dependencies
  - @baukit/async@0.47.1

## 0.47.0

### Minor Changes

- `ScopedPersistenceLifecycle` lists and deletes the data of signed-out accounts with
  `listSignedOutPartitions`, `deleteSignedOutPartition` and `purgeSignedOutPartitions`. It never deletes
  unsent changes without `discardUnsentChanges: true`, and the purge keeps a partition it can't read.
  **Action:** pass the new `countUnsentChanges` hook and call the purge with an age you choose. Without the
  hook the purge deletes nothing.
- `describeScopedPersistenceContract` proves that a deleted account leaves nothing in the store and that
  other accounts keep theirs. **Breaking:** the adapter needs two more functions. `erase(storeName)` runs
  your erase hook. `remaining(storeName)` returns the names of the files or databases still on the device.
- `InMemoryStorePool` has `delete(storeName)` and `names()`.
- The partition registry records when an account's data was last used. Registries of older versions stay
  valid.

### Patch Changes

- `ScopedPersistenceLifecycle` with an `erasureMarker` finishes every account deletion that stopped
  halfway, at the next start and whoever signs in. Before, it did so only when the deleted profile was
  selected again, which never happens, so the data stayed on the device. It deletes unsent changes of that
  account too. A deletion that fails is tried again at the next sign-in or sign-out. **Action:** your `erase`
  hook must succeed when the data is already gone.
- A crash while `SecureStoreScopedPersistenceRegistryStore` writes no longer blocks every account. The new
  registry goes into unused items, and one small write switches to it. It reads the items of 0.46. An older
  app version can't read the new items, so a downgrade blocks local data. Tests that look at the raw items
  find them at `<key>.a.<n>` or `<key>.b.<n>`.

### Minor Changes

- Release the coordinated baukit 0.47.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.47.0

## 0.46.0

### Minor Changes

- `useSessionPersistence` takes the session end reason `account_changed` and closes the old profile's data,
  as it does for `signed_out`.

### Minor Changes

- Release the coordinated baukit 0.46.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.46.0

## 0.45.0

### Minor Changes

- Release the coordinated baukit 0.45.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.45.0

## 0.44.0

### Minor Changes

- Release the coordinated baukit 0.44.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.44.0

## 0.43.2

### Patch Changes

- Release the coordinated baukit 0.43.2 train.
- Updated dependencies
  - @baukit/async@0.43.2

## 0.43.1

### Patch Changes

- Release the coordinated baukit 0.43.1 train.
- Updated dependencies
  - @baukit/async@0.43.1

## 0.43.0

- New `@baukit/data-contracts/differential` subpath: `checkStorageDifferential` runs seeded command streams against `InMemoryStore` and an adapter and throws the shortest failing stream. `describeStorageDifferentialContract` in `/vitest` registers it. The Dexie and Expo SQLite adapters run it, and the Expo SQLite device conformance app runs it on Android.

### Minor Changes

- Release the coordinated baukit 0.43.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.43.0

## 0.42.0

### Minor Changes

- Release the coordinated baukit 0.42.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.42.0

## 0.41.1

### Patch Changes

- Release the coordinated baukit 0.41.1 train.
- Updated dependencies
  - @baukit/async@0.41.1

## 0.41.0

- Errors that replace a caught error keep it in `cause`.
- New dependency `@baukit/async`.
- `useSessionPersistence` from `@baukit/data-contracts/react` opens, closes and erases the profile's partition as the session changes.
- `WebStorageScopedPersistenceRegistryStore` and `SecureStoreScopedPersistenceRegistryStore` store the partition registry.
- `ScopedPersistenceLifecycle.subscribe(listener)` reports state changes.

### Minor Changes

- Release the coordinated baukit 0.41.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.41.0

## 0.40.0

### Minor Changes

- Release the coordinated baukit 0.40.0 train.

## 0.39.0

### Minor Changes

- Release the coordinated baukit 0.39.0 train.

## 0.38.0

### Minor Changes

- Release the coordinated baukit 0.38.0 train.

## 0.37.0

### Minor Changes

- Release the coordinated baukit 0.37.0 train.

## 0.36.1

### Patch Changes

- Release the coordinated baukit 0.36.1 train.

## 0.36.0

### Minor Changes

- Release the coordinated baukit 0.36.0 train.

## 0.35.1

### Patch Changes

- Release the coordinated baukit 0.35.1 train.

## 0.35.0

### Minor Changes

- Release the coordinated baukit 0.35.0 train.

## 0.34.1

### Patch Changes

- Release the coordinated baukit 0.34.1 train.

## 0.34.0

### Minor Changes

- Release the coordinated baukit 0.34.0 train.

## 0.33.0

### Minor Changes

- Release the coordinated baukit 0.33.0 train.

## 0.32.0

### Minor Changes

- Release the coordinated baukit 0.32.0 train.

## 0.31.0

- Breaking: `ScopedPersistenceLifecycle.handleProfileErased`, `handleSessionExpired` and `blockIdentityMismatch` take the subject and do nothing while another subject is selected, so a stale signal cannot erase another account's partition.
- Breaking: `WebStorageKeyValueStore` delimits namespace and key with U+001F. Pass `{ migrateLegacyKeys: true }` to move old values on first use.
- Breaking: a failing `beforeServerErase` hook aborts `eraseProductProfile` with `server-failure` at stage `before-server`. `erasureMarker` finishes an interrupted local delete on the next start.

See `docs/migrations/client-identity-signals.md`.

### Minor Changes

- Release the coordinated baukit 0.31.0 train.

## 0.30.6

### Patch Changes

- Release the coordinated baukit 0.30.6 train.

## 0.30.5

### Patch Changes

- Release the coordinated baukit 0.30.5 train.

## 0.30.4

### Patch Changes

- Release the coordinated baukit 0.30.4 train.

## 0.30.3

### Patch Changes

- Release the coordinated baukit 0.30.3 train.

## 0.30.2

### Patch Changes

- Release the coordinated baukit 0.30.2 train.

## 0.30.1

### Patch Changes

- Release the coordinated baukit 0.30.1 train.

## 0.30.0

### Minor Changes

- Release the coordinated baukit 0.30.0 train.

## 0.29.0

### Minor Changes

- Release the coordinated baukit 0.29.0 train.

## 0.28.8

### Patch Changes

- Release the coordinated baukit 0.28.8 train.

## 0.28.7

### Patch Changes

- Release the coordinated baukit 0.28.7 train.

## 0.28.6

### Patch Changes

- Release the coordinated baukit 0.28.6 train.

## 0.28.5

### Patch Changes

- Release the coordinated baukit 0.28.5 train.

## 0.28.4

### Patch Changes

- Release the coordinated baukit 0.28.4 train.

## 0.28.3

### Patch Changes

- Release the coordinated baukit 0.28.3 train.

## 0.28.2

### Patch Changes

- Release the coordinated baukit 0.28.2 train.

## 0.28.1

### Patch Changes

- Release the coordinated baukit 0.28.1 train.

## 0.28.0

### Minor Changes

- Release the coordinated baukit 0.28.0 train.

## 0.27.4

### Patch Changes

- Release the coordinated baukit 0.27.4 train.

## 0.27.3

### Patch Changes

- Release the coordinated baukit 0.27.3 train.

## 0.27.2

### Patch Changes

- Release the coordinated baukit 0.27.2 train.

## 0.27.1

### Patch Changes

- Release the coordinated baukit 0.27.1 train.

## 0.27.0

### Minor Changes

- Release the coordinated baukit 0.27.0 train.

## 0.26.7

### Patch Changes

- Release the coordinated baukit 0.26.7 train.

## 0.26.6

### Patch Changes

- Release the coordinated baukit 0.26.6 train.

## 0.26.5

### Patch Changes

- Release the coordinated baukit 0.26.5 train.

## 0.26.4

### Patch Changes

- Release the coordinated baukit 0.26.4 train.

## 0.26.3

### Patch Changes

- Release the coordinated baukit 0.26.3 train.

## 0.26.2

### Patch Changes

- Release the coordinated baukit 0.26.2 train.

## 0.26.1

### Patch Changes

- Release the coordinated baukit 0.26.1 train.

## 0.26.0

### Minor Changes

- Release the coordinated baukit 0.26.0 train.

## 0.25.2

### Patch Changes

- Release the coordinated baukit 0.25.2 train.

## 0.25.1

### Patch Changes

- Release the coordinated baukit 0.25.1 train.

## 0.25.0

### Minor Changes

- Release the coordinated baukit 0.25.0 train.

## 0.24.0

### Minor Changes

- Release the coordinated baukit 0.24.0 train.

## 0.23.0

### Minor Changes

- Release the coordinated baukit 0.23.0 train.

## 0.22.0

### Minor Changes

- Release the coordinated baukit 0.22.0 train.

## 0.21.0

### Minor Changes

- Release the coordinated baukit 0.21.0 train.

## 0.20.0

### Minor Changes

- Release the coordinated baukit 0.20.0 train.

## 0.19.2

### Patch Changes

- Release the coordinated baukit 0.19.2 train.

## 0.19.1

### Patch Changes

- Release the coordinated baukit 0.19.1 train.

## 0.19.0

### Minor Changes

- Release the coordinated baukit 0.19.0 train.

## 0.18.3

### Patch Changes

- Release the coordinated baukit 0.18.3 train.

## 0.18.2

### Patch Changes

- Release the coordinated baukit 0.18.2 train.

## 0.18.1

### Patch Changes

- Release the coordinated baukit 0.18.1 train.

## 0.18.0

### Minor Changes

- Release the coordinated baukit 0.18.0 train.

## 0.17.1

### Patch Changes

- Release the coordinated baukit 0.17.1 train.

## 0.17.0

### Minor Changes

- Release the coordinated baukit 0.17.0 train.

## 0.16.0

### Minor Changes

- Release the coordinated baukit 0.16.0 train.

## 0.15.0

### Minor Changes

- Release the coordinated baukit 0.15.0 train.

## 0.14.1

### Patch Changes

- Release the coordinated baukit 0.14.1 train.

## 0.14.0

### Minor Changes

- 1ff4ecb: Breaking: the scoped-store registry no longer claims unowned legacy stores. `LegacyStoreOwnership`, `LegacyStoreInspection`, `inspectLegacy` and `legacyStoreName` are gone, and `ResolvedScopedStore` is `{ storeName }` without `claimedLegacy` or `legacyClaimedBySubject`.
- Release the coordinated baukit 0.14.0 train.

## 0.13.0

### Minor Changes

- Release the coordinated baukit 0.13.0 train.

## 0.12.2

### Patch Changes

- Release the coordinated baukit 0.12.2 train.

## 0.12.1

### Patch Changes

- Release the coordinated baukit 0.12.1 train.

## 0.12.0

### Minor Changes

- Release the coordinated baukit 0.12.0 train.

## 0.11.3

### Patch Changes

- Release the coordinated baukit 0.11.3 train.

## 0.11.2

### Patch Changes

- Release the coordinated baukit 0.11.2 train.

## 0.11.1

### Patch Changes

- Release the coordinated baukit 0.11.1 train.

## 0.11.0

### Minor Changes

- Release the coordinated baukit 0.11.0 train.

## 0.10.32

### Patch Changes

- Release the coordinated baukit 0.10.32 train.

## 0.10.31

### Patch Changes

- Release the coordinated baukit 0.10.31 train.

## 0.10.30

### Patch Changes

- Release the coordinated baukit 0.10.30 train.

## 0.10.29

- Add `cleanup` to `profile-erased` lifecycle states so consumers can distinguish
  pending cleanup, successful erasure, and cleanup failures, including when the
  erased subject is selected again.

### Patch Changes

- Release the coordinated baukit 0.10.29 train.

## 0.10.28

### Patch Changes

- Release the coordinated baukit 0.10.28 train.

## 0.10.27

### Patch Changes

- Release the coordinated baukit 0.10.27 train.

## 0.10.26

### Patch Changes

- Release the coordinated baukit 0.10.26 train.

## 0.10.25

### Patch Changes

- Release the coordinated baukit 0.10.25 train.

## 0.10.24

### Patch Changes

- Release the coordinated baukit 0.10.24 train.

## 0.10.23

### Patch Changes

- Release the coordinated baukit 0.10.23 train.

## 0.10.22

### Patch Changes

- Release the coordinated baukit 0.10.22 train.

## 0.10.21

### Patch Changes

- Release the coordinated baukit 0.10.21 train.

## 0.10.20

### Minor Changes

- 178a4ea: Add inclusive `checkRange` checks and range entries in limits policy schemas. Reject inverted
  bounds and invalid integers. Map failed range checks to `LimitRangeError` with the `out_of_range`
  reason, field, measured value, minimum, and maximum.

### Patch Changes

- Release the coordinated baukit 0.10.20 train.

## 0.10.19

- Add `ScopedPersistenceLifecycle.handleProfileErased()` and blocked reason `profile-erased`. It erases the last selected partition even after session cleanup closes it, removes its registry entry, and blocks with any cleanup error. Transitions remain serialized, and concurrent selection cannot reopen the erased profile.

### Minor Changes

- 7662c50: Add `ScopedPersistenceLifecycle.handleProfileErased()` and blocked reason `profile-erased`. Erase the last selected partition even after session cleanup closes it, remove its registry entry, and keep cleanup errors in the blocked state. Serialize erasure with identity transitions so a concurrent selection cannot reopen the erased profile.

### Patch Changes

- Release the coordinated baukit 0.10.19 train.

## 0.10.18

### Patch Changes

- Release the coordinated baukit 0.10.18 train.

## 0.10.17

### Patch Changes

- Release the coordinated baukit 0.10.17 train.

## 0.10.16

### Patch Changes

- Release the coordinated baukit 0.10.16 train.

## 0.10.15

### Patch Changes

- Release the coordinated baukit 0.10.15 train.

## 0.10.14

### Patch Changes

- Release the coordinated baukit 0.10.14 train.

## 0.10.13

### Patch Changes

- Release the coordinated baukit 0.10.13 train.

## 0.10.12

### Patch Changes

- Release the coordinated baukit 0.10.12 train.

## 0.10.11

### Patch Changes

- Release the coordinated baukit 0.10.11 train.

## 0.10.10

### Patch Changes

- Release the coordinated baukit 0.10.10 train.

## 0.10.9

### Patch Changes

- Release the coordinated baukit 0.10.9 train.

## 0.10.8

### Patch Changes

- Release the coordinated baukit 0.10.8 train.

## 0.10.7

### Patch Changes

- Release the coordinated baukit 0.10.7 train.

## 0.10.6

### Patch Changes

- Release the coordinated baukit 0.10.6 train.

## 0.10.5

### Patch Changes

- Release the coordinated baukit 0.10.5 train.

## 0.10.4

### Patch Changes

- Release the coordinated baukit 0.10.4 train.

## 0.10.3

### Patch Changes

- Release the coordinated baukit 0.10.3 train.

## 0.10.2

### Patch Changes

- Release the coordinated baukit 0.10.2 train.

## 0.10.1

### Patch Changes

- Release the coordinated baukit 0.10.1 train.

## 0.10.0

- Move shipped notes out of Unreleased into their release sections.

### Minor Changes

- Release the coordinated baukit 0.10.0 train.

## 0.9.0

### Minor Changes

- Release the coordinated baukit 0.9.0 train.

## 0.8.0

### Minor Changes

- Release the coordinated baukit 0.8.0 train.

## 0.7.4

### Patch Changes

- Release the coordinated baukit 0.7.4 train.

## 0.7.3

- Publish the TypeScript sources referenced by JavaScript and declaration maps. Check source paths in the packed archive.
- Document pending wire receipts and local fence confirmations separately. Test pending, completed and failed receipts with the shared Rust vectors.

### Patch Changes

- Release the coordinated baukit 0.7.3 train.

## 0.7.2

### Patch Changes

- Release the coordinated baukit 0.7.2 train.

## 0.7.1

### Patch Changes

- Release the coordinated baukit 0.7.1 train.

## 0.7.0

- Report `pending` after server profile erasure commits but sign-in account deletion is still finishing. Keep local cleanup and sign-out in the committed flow. A pending receipt may have a null operation ID when a `profile_erased` fence confirms the commit without a receipt.

### Minor Changes

- Release the coordinated baukit 0.7.0 train.

## 0.6.0

### Minor Changes

- Release the coordinated baukit 0.6.0 train.

## 0.5.2

### Patch Changes

- Release the coordinated baukit 0.5.2 train.

## 0.5.1

### Patch Changes

- 06cc669: Add two `encodeCsv` options that keep a null cell apart from empty text. `quoteAllCells: true` quotes every text and numeric cell and leaves null cells unquoted. `nullMarker` writes a marker such as `\N` unquoted for a null cell and quotes a text cell with the same content; an empty marker or one holding a double quote, comma, CR, or LF throws a `RangeError`. `baukit_core::export::CsvOptions` gains `with_all_cells_quoted` and `with_null_marker`, and both pass five new shared vectors.

  Default output is unchanged. No breaking changes.

- d423b98: Add `DurableDraft.move(scope)`, which hands an open draft to another scope, for example from a "new" draft to the record the server created. It writes a dirty or stored value under the new key, deletes the old key, keeps the value, revision, and submission state, and sends later saves to the new key. It resolves `moved`, `blocked`, or `stale` and rejects with `DraftPersistenceError` on a storage failure, leaving the draft on the old scope.

  Add the `isScopeActive` option to `createDurableDraft`. The helper calls it before every write or delete; when it returns false, `save`, `clear`, and `move` resolve `stale` without touching storage. Reads are not checked.

  Breaking: the `DurableDraft` interface gains the required `move` method, so a product's own implementation of that interface must add it. Code that only calls `createDurableDraft` is unaffected.

- e26045b: Add `KeyValueStore.clearPrefix(prefix)`, which deletes every key that starts with `prefix`. Matching is exact and case-sensitive, no character is a wildcard, and an empty prefix clears the store. `InMemoryKeyValueStore`, `DexieKeyValueStore` (one IndexedDB key range), and the Expo SQLite key-value store (a UTF-8 byte prefix match inside the store's namespace) implement it, and `describeKeyValueContract` checks it, including SQL `LIKE` wildcards, case, emoji, and U+FFFF. The Dexie real-browser suite now runs the key-value contract too.

  Breaking: `KeyValueStore` gains a required method, so a product's own `KeyValueStore` implementation must add `clearPrefix`.

- Release the coordinated baukit 0.5.1 train.
- 403805a: Add `WebStorageKeyValueStore`, a `KeyValueStore` over `sessionStorage` or `localStorage`. It keeps every key under a required non-empty namespace, stores JSON text, rejects instead of throwing on storage failures, and maps a full storage to `StorageError` `storage_quota_exceeded`. It passes `describeKeyValueContract`. No breaking changes.

## 0.5.0

### Minor Changes

- 8d268e1: Add a `default` export condition next to `import` on every export except the ESM-only `./vitest` subpaths. Jest and other CommonJS-condition resolvers now find `@baukit/*` without a `moduleNameMapper`. Each package's `test` script packs the package and resolves every export under `require` conditions from the archive.
- acaab1b: Add `parseLimitsPolicy`, `LimitsPolicyError`, `LimitError`, and `enforceLimit` to `/limits`. `parseLimitsPolicy(value, schema)` validates a limits policy file against a schema that names the version, the keys of each section, and the keys allowed to be zero. It returns a result typed from the schema. `enforceLimit(field, reason, check)` turns `LimitExceededError` into `LimitError` with `reason`, `field`, `measured`, and `allowed`.

  The web and mobile templates now call these instead of generating their own parser. Products that copied the template's `parseLimitsPolicy`, `LimitsPolicyError`, and `LimitError` can delete them and declare a schema. `LimitError` gains `measured` and `allowed`, and invalid counts now throw the package's `RangeError` message (`measured must be a non-negative safe integer`) instead of the generated `<field> count must be a non-negative integer`.

  No breaking changes to existing package exports.

- Release the coordinated baukit 0.5.0 train.
- d9225d5: Add two opt-in entry points, neither re-exported from the package root and neither depending on React.

  `/revisioned-writes` adds `createRevisionedWriteQueue`. It sends one write at a time with the last acknowledged revision, keeps edits made during a write as a separate unsent value, and combines queued edits with a caller `coalesce` function. The write callback returns `accepted`, `conflict`, or `rejected`. A conflict pauses the queue until `reset`. A throw means the outcome is unknown: the queue keeps the exact value and revision apart from newer edits, and `retry` sends them again with `afterUnknownOutcome: true`. `reset` fences account and document switches and aborts the in-flight write through the injected `AbortSignal`. The snapshot works with `useSyncExternalStore`.

  `/durable-draft` adds `createDurableDraft`, which keeps a form value in any `KeyValueStore` as `{ version, value }` through a versioned codec that validates unchecked JSON. The snapshot reports `recovery` (`none`, `restored`, `corrupt`, `unsupported-version`, `unavailable`), `persistence` (`loading`, `idle`, `saving`, `clearing`, `failed`), `dirty`, and `localRevision`. `clear` takes `submitted` with the confirmed local revision, which keeps newer edits, or `discarded`. A failed deletion stays in the snapshot. Storage failures throw `DraftPersistenceError` without keys or draft content.

  No breaking changes.

- a9fa22e: Add the `/export` entry point, also re-exported from the package root. `encodeCsv` writes RFC 4180 CSV with CRLF record separators and neutralizes spreadsheet formulas by default: a text cell that starts with `=`, `+`, `-`, `@`, tab, or carriage return, or with `=`, `+`, `-`, or `@` after leading spaces, tabs, CR, or LF, gets a leading apostrophe. Pass `neutralizeFormulas: false` to turn this off, and `byteOrderMark: true` to start the output with U+FEFF. Finite `number` cells and `{ numeric }` cells (built with `csvNumeric`) must match the JSON number grammar and are written without neutralization, so `-5` stays a number. Invalid numeric cells, unpaired surrogates, and unsupported runtime values throw `CsvEncodeError` with a code, row index, and column index, never the cell value. `ShareOutcome` and `SHARE_OUTCOMES` name the share or save results `shared`, `saved`, `cancelled`, `unavailable`, and `failed`; no Expo implementation ships yet. `baukit_core::export::encode_csv` passes the same vectors in `fixtures/export-csv/csv-encoding-v1.json`.

  No breaking changes.

## 0.4.0

### Minor Changes

- Release the coordinated baukit 0.4.0 train.

## 0.3.0

### Minor Changes

- 40882f6: Add bounded import-envelope preparation, atomic commit orchestration, and adapter conformance cases.
- Release the coordinated baukit 0.3.0 train.
- 5472d3d: Add production resource-budget measurements and checks for trimmed Unicode scalars, compact JSON UTF-8 bytes, byte arrays, and collections.

## 0.2.1

### Patch Changes

- Release the coordinated baukit 0.2.1 train.

## 0.2.0

### Minor Changes

- Release the coordinated baukit 0.2.0 train.

## 0.1.2

### Patch Changes

- Release the coordinated baukit 0.1.2 train.

## 0.1.1

### Patch Changes

- Release the coordinated baukit 0.1.1 train.

## 0.1.0

### Minor Changes

- First public release of `@baukit/data-contracts`.
