# @baukit/data-contracts-dexie

## Unreleased

## 0.56.0

### Minor Changes

- Release the coordinated baukit 0.56.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.56.0
  - @baukit/data-contracts@0.56.0

## 0.55.0

### Added

- `classifyDexieOpenFailure` (`DexieOpenProbeOptions`), also used by `openDexieStore`, writes 4 MiB into a temporary database when `open()` fails and reports `storage_quota_exceeded` on a full disk where WebKit otherwise reports a damaged database.
- `reportIndexFailure` (`DexieUpgrade`) wraps `.upgrade()` callbacks so `open()` rejects with `ConstraintError` when stored rows break a new unique index.

### Minor Changes

- Release the coordinated baukit 0.55.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.55.0
  - @baukit/data-contracts@0.55.0

## 0.54.0

### Minor Changes

- Release the coordinated baukit 0.54.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.54.0

## 0.53.0

### Added

- `putMany`, `deleteMany` and `list({ prefix })` on the record store. A batch that fails in IndexedDB aborts the transaction it runs in, also when the callback or an `attempt` catches the error.

### Changed

- **Breaking:** Schema version 2 adds the table for refused rows. An older app still opens the database and does not see that table. `DexieRefusedRowStore`, `dexieRowTransaction`, `dexieRowRefusal` and `enableAttempts` are for apps with their own schema.

### Minor Changes

- Release the coordinated baukit 0.53.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.53.0

## 0.52.0

### Fixed

- A call on a transaction context that comes from outside the callback, such as an event handler or a timer, no longer runs in a transaction of its own, where its write survived a rollback. When the browser does not accept the call, it rejects with `storage_closed` and stores nothing.
- A call on the store no longer joins a transaction, or fails, after code awaited one of the transaction's calls.

### Changed

- The context refuses calls as soon as the callback has settled.
- Test with Playwright 1.66.1.

### Minor Changes

- Release the coordinated baukit 0.52.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.52.0

## 0.51.4

### Patch Changes

- Release the coordinated baukit 0.51.4 train.
- Updated dependencies
  - @baukit/data-contracts@0.51.4

## 0.51.3

### Patch Changes

- Release the coordinated baukit 0.51.3 train.
- Updated dependencies
  - @baukit/data-contracts@0.51.3

## 0.51.2

### Patch Changes

- Release the coordinated baukit 0.51.2 train.
- Updated dependencies
  - @baukit/data-contracts@0.51.2

## 0.51.1

### Patch Changes

- Release the coordinated baukit 0.51.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.51.1

## 0.51.0

### Minor Changes

- Release the coordinated baukit 0.51.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.51.0

## 0.50.0

### Minor Changes

- Release the coordinated baukit 0.50.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.50.0

## 0.49.3

### Patch Changes

- Release the coordinated baukit 0.49.3 train.
- Updated dependencies
  - @baukit/data-contracts@0.49.3

## 0.49.2

### Patch Changes

- Release the coordinated baukit 0.49.2 train.
- Updated dependencies
  - @baukit/data-contracts@0.49.2

## 0.49.1

### Patch Changes

- Release the coordinated baukit 0.49.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.49.1

## 0.49.0

- Test with Playwright 1.66.0.

### Minor Changes

- Release the coordinated baukit 0.49.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.49.0

## 0.48.0

### Minor Changes

- Release the coordinated baukit 0.48.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.48.0

## 0.47.1

### Patch Changes

- Release the coordinated baukit 0.47.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.47.1

## 0.47.0

### Minor Changes

- `dexiePartitionStorage` returns the lifecycle hooks that count unsent changes in a closed database and
  delete it.

### Minor Changes

- Release the coordinated baukit 0.47.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.47.0

## 0.46.0

### Minor Changes

- Release the coordinated baukit 0.46.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.46.0

## 0.45.0

### Minor Changes

- Release the coordinated baukit 0.45.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.45.0

## 0.44.0

### Minor Changes

- Release the coordinated baukit 0.44.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.44.0

## 0.43.2

### Patch Changes

- Release the coordinated baukit 0.43.2 train.
- Updated dependencies
  - @baukit/data-contracts@0.43.2

## 0.43.1

### Patch Changes

- Release the coordinated baukit 0.43.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.43.1

## 0.43.0

### Minor Changes

- Release the coordinated baukit 0.43.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.43.0

## 0.42.0

### Minor Changes

- Release the coordinated baukit 0.42.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.42.0

## 0.41.1

### Patch Changes

- Release the coordinated baukit 0.41.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.41.1

## 0.41.0

- Errors that replace a caught error keep it in `cause`.

### Minor Changes

- Release the coordinated baukit 0.41.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.41.0

## 0.40.0

### Minor Changes

- Release the coordinated baukit 0.40.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.40.0

## 0.39.0

### Minor Changes

- Release the coordinated baukit 0.39.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.39.0

## 0.38.0

### Minor Changes

- Release the coordinated baukit 0.38.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.38.0

## 0.37.0

### Minor Changes

- Release the coordinated baukit 0.37.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.37.0

## 0.36.1

### Patch Changes

- Release the coordinated baukit 0.36.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.36.1

## 0.36.0

### Minor Changes

- Release the coordinated baukit 0.36.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.36.0

## 0.35.1

### Patch Changes

- Release the coordinated baukit 0.35.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.35.1

## 0.35.0

### Minor Changes

- Release the coordinated baukit 0.35.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.35.0

## 0.34.1

### Patch Changes

- Release the coordinated baukit 0.34.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.34.1

## 0.34.0

### Minor Changes

- Release the coordinated baukit 0.34.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.34.0

## 0.33.0

### Minor Changes

- Release the coordinated baukit 0.33.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.33.0

## 0.32.0

### Minor Changes

- Release the coordinated baukit 0.32.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.32.0

## 0.31.0

### Minor Changes

- Release the coordinated baukit 0.31.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.31.0

## 0.30.6

### Patch Changes

- Release the coordinated baukit 0.30.6 train.
- Updated dependencies
  - @baukit/data-contracts@0.30.6

## 0.30.5

### Patch Changes

- Release the coordinated baukit 0.30.5 train.
- Updated dependencies
  - @baukit/data-contracts@0.30.5

## 0.30.4

### Patch Changes

- Release the coordinated baukit 0.30.4 train.
- Updated dependencies
  - @baukit/data-contracts@0.30.4

## 0.30.3

### Patch Changes

- Release the coordinated baukit 0.30.3 train.
- Updated dependencies
  - @baukit/data-contracts@0.30.3

## 0.30.2

### Patch Changes

- Release the coordinated baukit 0.30.2 train.
- Updated dependencies
  - @baukit/data-contracts@0.30.2

## 0.30.1

### Patch Changes

- Release the coordinated baukit 0.30.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.30.1

## 0.30.0

### Minor Changes

- Release the coordinated baukit 0.30.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.30.0

## 0.29.0

### Minor Changes

- Release the coordinated baukit 0.29.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.29.0

## 0.28.8

### Patch Changes

- Release the coordinated baukit 0.28.8 train.
- Updated dependencies
  - @baukit/data-contracts@0.28.8

## 0.28.7

### Patch Changes

- Release the coordinated baukit 0.28.7 train.
- Updated dependencies
  - @baukit/data-contracts@0.28.7

## 0.28.6

### Patch Changes

- Release the coordinated baukit 0.28.6 train.
- Updated dependencies
  - @baukit/data-contracts@0.28.6

## 0.28.5

### Patch Changes

- Release the coordinated baukit 0.28.5 train.
- Updated dependencies
  - @baukit/data-contracts@0.28.5

## 0.28.4

### Patch Changes

- Release the coordinated baukit 0.28.4 train.
- Updated dependencies
  - @baukit/data-contracts@0.28.4

## 0.28.3

### Patch Changes

- Release the coordinated baukit 0.28.3 train.
- Updated dependencies
  - @baukit/data-contracts@0.28.3

## 0.28.2

### Patch Changes

- Release the coordinated baukit 0.28.2 train.
- Updated dependencies
  - @baukit/data-contracts@0.28.2

## 0.28.1

### Patch Changes

- Release the coordinated baukit 0.28.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.28.1

## 0.28.0

### Minor Changes

- Release the coordinated baukit 0.28.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.28.0

## 0.27.4

### Patch Changes

- Release the coordinated baukit 0.27.4 train.
- Updated dependencies
  - @baukit/data-contracts@0.27.4

## 0.27.3

### Patch Changes

- Release the coordinated baukit 0.27.3 train.
- Updated dependencies
  - @baukit/data-contracts@0.27.3

## 0.27.2

### Patch Changes

- Release the coordinated baukit 0.27.2 train.
- Updated dependencies
  - @baukit/data-contracts@0.27.2

## 0.27.1

### Patch Changes

- Release the coordinated baukit 0.27.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.27.1

## 0.27.0

### Minor Changes

- Release the coordinated baukit 0.27.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.27.0

## 0.26.7

### Patch Changes

- Release the coordinated baukit 0.26.7 train.
- Updated dependencies
  - @baukit/data-contracts@0.26.7

## 0.26.6

### Patch Changes

- Release the coordinated baukit 0.26.6 train.
- Updated dependencies
  - @baukit/data-contracts@0.26.6

## 0.26.5

### Patch Changes

- Release the coordinated baukit 0.26.5 train.
- Updated dependencies
  - @baukit/data-contracts@0.26.5

## 0.26.4

### Patch Changes

- Release the coordinated baukit 0.26.4 train.
- Updated dependencies
  - @baukit/data-contracts@0.26.4

## 0.26.3

### Patch Changes

- Release the coordinated baukit 0.26.3 train.
- Updated dependencies
  - @baukit/data-contracts@0.26.3

## 0.26.2

### Patch Changes

- Release the coordinated baukit 0.26.2 train.
- Updated dependencies
  - @baukit/data-contracts@0.26.2

## 0.26.1

### Patch Changes

- Release the coordinated baukit 0.26.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.26.1

## 0.26.0

### Minor Changes

- Release the coordinated baukit 0.26.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.26.0

## 0.25.2

### Patch Changes

- Release the coordinated baukit 0.25.2 train.
- Updated dependencies
  - @baukit/data-contracts@0.25.2

## 0.25.1

### Patch Changes

- Release the coordinated baukit 0.25.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.25.1

## 0.25.0

### Minor Changes

- Release the coordinated baukit 0.25.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.25.0

## 0.24.0

### Minor Changes

- Release the coordinated baukit 0.24.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.24.0

## 0.23.0

### Minor Changes

- Release the coordinated baukit 0.23.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.23.0

## 0.22.0

### Minor Changes

- Release the coordinated baukit 0.22.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.22.0

## 0.21.0

### Minor Changes

- Release the coordinated baukit 0.21.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.21.0

## 0.20.0

### Minor Changes

- Release the coordinated baukit 0.20.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.20.0

## 0.19.2

### Patch Changes

- Release the coordinated baukit 0.19.2 train.
- Updated dependencies
  - @baukit/data-contracts@0.19.2

## 0.19.1

### Patch Changes

- Release the coordinated baukit 0.19.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.19.1

## 0.19.0

### Minor Changes

- Release the coordinated baukit 0.19.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.19.0

## 0.18.3

### Patch Changes

- Release the coordinated baukit 0.18.3 train.
- Updated dependencies
  - @baukit/data-contracts@0.18.3

## 0.18.2

### Patch Changes

- Release the coordinated baukit 0.18.2 train.
- Updated dependencies
  - @baukit/data-contracts@0.18.2

## 0.18.1

### Patch Changes

- Release the coordinated baukit 0.18.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.18.1

## 0.18.0

### Minor Changes

- Release the coordinated baukit 0.18.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.18.0

## 0.17.1

### Patch Changes

- Release the coordinated baukit 0.17.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.17.1

## 0.17.0

### Minor Changes

- Release the coordinated baukit 0.17.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.17.0

## 0.16.0

### Minor Changes

- Release the coordinated baukit 0.16.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.16.0

## 0.15.0

### Minor Changes

- Release the coordinated baukit 0.15.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.15.0

## 0.14.1

### Patch Changes

- Release the coordinated baukit 0.14.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.14.1

## 0.14.0

### Minor Changes

- Release the coordinated baukit 0.14.0 train.

### Patch Changes

- Updated dependencies [1ff4ecb]
- Updated dependencies
  - @baukit/data-contracts@0.14.0

## 0.13.0

### Minor Changes

- Release the coordinated baukit 0.13.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.13.0

## 0.12.2

### Patch Changes

- Release the coordinated baukit 0.12.2 train.
- Updated dependencies
  - @baukit/data-contracts@0.12.2

## 0.12.1

### Patch Changes

- Release the coordinated baukit 0.12.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.12.1

## 0.12.0

### Minor Changes

- Release the coordinated baukit 0.12.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.12.0

## 0.11.3

### Patch Changes

- Release the coordinated baukit 0.11.3 train.
- Updated dependencies
  - @baukit/data-contracts@0.11.3

## 0.11.2

### Patch Changes

- Release the coordinated baukit 0.11.2 train.
- Updated dependencies
  - @baukit/data-contracts@0.11.2

## 0.11.1

### Patch Changes

- Release the coordinated baukit 0.11.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.11.1

## 0.11.0

### Minor Changes

- Release the coordinated baukit 0.11.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.11.0

## 0.10.32

### Patch Changes

- Release the coordinated baukit 0.10.32 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.32

## 0.10.31

### Patch Changes

- Release the coordinated baukit 0.10.31 train.

## 0.10.30

### Patch Changes

- Release the coordinated baukit 0.10.30 train.

## 0.10.29

### Patch Changes

- Release the coordinated baukit 0.10.29 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.29

## 0.10.28

### Patch Changes

- Release the coordinated baukit 0.10.28 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.28

## 0.10.27

### Patch Changes

- Release the coordinated baukit 0.10.27 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.27

## 0.10.26

### Patch Changes

- Release the coordinated baukit 0.10.26 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.26

## 0.10.25

### Patch Changes

- Release the coordinated baukit 0.10.25 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.25

## 0.10.24

### Patch Changes

- Release the coordinated baukit 0.10.24 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.24

## 0.10.23

### Patch Changes

- Release the coordinated baukit 0.10.23 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.23

## 0.10.22

### Patch Changes

- Release the coordinated baukit 0.10.22 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.22

## 0.10.21

### Patch Changes

- Release the coordinated baukit 0.10.21 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.21

## 0.10.20

### Patch Changes

- Release the coordinated baukit 0.10.20 train.
- Updated dependencies [178a4ea]
- Updated dependencies
  - @baukit/data-contracts@0.10.20

## 0.10.19

### Patch Changes

- Release the coordinated baukit 0.10.19 train.
- Updated dependencies
- Updated dependencies [7662c50]
  - @baukit/data-contracts@0.10.19

## 0.10.18

### Patch Changes

- Release the coordinated baukit 0.10.18 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.18

## 0.10.17

### Patch Changes

- Release the coordinated baukit 0.10.17 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.17

## 0.10.16

### Patch Changes

- Release the coordinated baukit 0.10.16 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.16

## 0.10.15

### Patch Changes

- Release the coordinated baukit 0.10.15 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.15

## 0.10.14

### Patch Changes

- Release the coordinated baukit 0.10.14 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.14

## 0.10.13

### Patch Changes

- Release the coordinated baukit 0.10.13 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.13

## 0.10.12

### Patch Changes

- Release the coordinated baukit 0.10.12 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.12

## 0.10.11

### Patch Changes

- Release the coordinated baukit 0.10.11 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.11

## 0.10.10

### Patch Changes

- Release the coordinated baukit 0.10.10 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.10

## 0.10.9

### Patch Changes

- Release the coordinated baukit 0.10.9 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.9

## 0.10.8

### Patch Changes

- Release the coordinated baukit 0.10.8 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.8

## 0.10.7

### Patch Changes

- Release the coordinated baukit 0.10.7 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.7

## 0.10.6

### Patch Changes

- Release the coordinated baukit 0.10.6 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.6

## 0.10.5

### Patch Changes

- Release the coordinated baukit 0.10.5 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.5

## 0.10.4

### Patch Changes

- Release the coordinated baukit 0.10.4 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.4

## 0.10.3

### Patch Changes

- Release the coordinated baukit 0.10.3 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.3

## 0.10.2

### Patch Changes

- Release the coordinated baukit 0.10.2 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.2

## 0.10.1

### Patch Changes

- Release the coordinated baukit 0.10.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.10.1

## 0.10.0

- Move shipped notes out of Unreleased into their release sections.

### Minor Changes

- Release the coordinated baukit 0.10.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.10.0

## 0.9.0

### Minor Changes

- Release the coordinated baukit 0.9.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.9.0

## 0.8.0

### Minor Changes

- Release the coordinated baukit 0.8.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.8.0

## 0.7.4

### Patch Changes

- Release the coordinated baukit 0.7.4 train.
- Updated dependencies
  - @baukit/data-contracts@0.7.4

## 0.7.3

- Publish the TypeScript sources referenced by JavaScript and declaration maps. Check source paths in the packed archive.

### Patch Changes

- Release the coordinated baukit 0.7.3 train.
- Updated dependencies
  - @baukit/data-contracts@0.7.3

## 0.7.2

### Patch Changes

- Release the coordinated baukit 0.7.2 train.
- Updated dependencies
  - @baukit/data-contracts@0.7.2

## 0.7.1

### Patch Changes

- Release the coordinated baukit 0.7.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.7.1

## 0.7.0

### Minor Changes

- Release the coordinated baukit 0.7.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.7.0

## 0.6.0

### Minor Changes

- be675db: Raised peer floors to the versions Baukit now tests against. `@baukit/ui-tokens` takes ESLint 10 (`eslint ^10.11.0`), so products can leave ESLint 9. The Expo SDK 57 peers are `react-native ^0.86.3`, `expo-auth-session ^57.0.13`, `expo-secure-store ^57.0.4`, `expo-web-browser ^57.0.3`, `expo-sqlite ^57.0.3`, `expo-notifications ^57.0.21`, and `expo-network ^57.0.2`. `@baukit/data-contracts-dexie` needs `dexie ^4.4.6`.
- Release the coordinated baukit 0.6.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.6.0

## 0.5.2

### Patch Changes

- Release the coordinated baukit 0.5.2 train.
- Updated dependencies
  - @baukit/data-contracts@0.5.2

## 0.5.1

### Patch Changes

- e26045b: Add `KeyValueStore.clearPrefix(prefix)`, which deletes every key that starts with `prefix`. Matching is exact and case-sensitive, no character is a wildcard, and an empty prefix clears the store. `InMemoryKeyValueStore`, `DexieKeyValueStore` (one IndexedDB key range), and the Expo SQLite key-value store (a UTF-8 byte prefix match inside the store's namespace) implement it, and `describeKeyValueContract` checks it, including SQL `LIKE` wildcards, case, emoji, and U+FFFF. The Dexie real-browser suite now runs the key-value contract too.

  Breaking: `KeyValueStore` gains a required method, so a product's own `KeyValueStore` implementation must add `clearPrefix`.

- Release the coordinated baukit 0.5.1 train.
- Updated dependencies [06cc669]
- Updated dependencies [d423b98]
- Updated dependencies [e26045b]
- Updated dependencies
- Updated dependencies [403805a]
  - @baukit/data-contracts@0.5.1

## 0.5.0

### Minor Changes

- 8d268e1: Add a `default` export condition next to `import` on every export except the ESM-only `./vitest` subpaths. Jest and other CommonJS-condition resolvers now find `@baukit/*` without a `moduleNameMapper`. Each package's `test` script packs the package and resolves every export under `require` conditions from the archive.
- Release the coordinated baukit 0.5.0 train.

### Patch Changes

- Updated dependencies [8d268e1]
- Updated dependencies [acaab1b]
- Updated dependencies
- Updated dependencies [d9225d5]
- Updated dependencies [a9fa22e]
  - @baukit/data-contracts@0.5.0

## 0.4.0

### Minor Changes

- Release the coordinated baukit 0.4.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.4.0

## 0.3.0

### Minor Changes

- Release the coordinated baukit 0.3.0 train.

### Patch Changes

- Updated dependencies [40882f6]
- Updated dependencies
- Updated dependencies [5472d3d]
  - @baukit/data-contracts@0.3.0

## 0.2.1

### Patch Changes

- Release the coordinated baukit 0.2.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.2.1

## 0.2.0

### Minor Changes

- Release the coordinated baukit 0.2.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.2.0

## 0.1.2

### Patch Changes

- Release the coordinated baukit 0.1.2 train.
- Updated dependencies
  - @baukit/data-contracts@0.1.2

## 0.1.1

### Patch Changes

- Release the coordinated baukit 0.1.1 train.
- Updated dependencies
  - @baukit/data-contracts@0.1.1

## 0.1.0

### Minor Changes

- First public release of `@baukit/data-contracts-dexie`.
