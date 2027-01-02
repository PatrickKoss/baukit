# @baukit/data-contracts-expo-sqlite

## Unreleased

## 0.56.0

### Minor Changes

- Release the coordinated baukit 0.56.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.56.0

## 0.55.0

### Fixed

- A full disk is reported as `storage_quota_exceeded`.

### Minor Changes

- Release the coordinated baukit 0.55.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.55.0

## 0.54.0

### Minor Changes

- Release the coordinated baukit 0.54.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.54.0

## 0.53.0

### Added

- `putMany`, `deleteMany` and `list({ prefix })` on the record store. A batch uses one statement for many records.

### Changed

- **Breaking:** The table `baukit_refused_rows` holds refused rows, and `attempt` undoes one row through a savepoint. New: `SqliteRefusedRowStore`, `sqliteRowTransaction` and `sqliteRowRefusal`.
- The README opens databases with `useNewConnection: true` and says why.

### Minor Changes

- Release the coordinated baukit 0.53.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/data-contracts@0.53.0

## 0.52.0

### Added

- `foreignKeys: false` in the options of `ExpoSqliteConnection` switches foreign keys off on the handle. Use it when synced tables reference each other: a pull can bring a child before its parent, and with foreign keys on that page fails on every retry. `ON DELETE` actions then no longer fire. The default stays on.

### Fixed

- `ExpoSqliteStore.withTransaction` and `ExpoSqliteConnection.transaction` wait for every running statement before they commit, roll back or close. Before, one failed write among several at once rolled back while the others still ran, and on `ExpoSqliteConnection` those were stored for good.
- The caller gets the error of the callback, also when the rollback itself fails.
- When SQLite rolls a transaction back by itself, for example because the disk is full, later statements of that transaction fail with `storage_closed`. Before, SQLite committed each of them on its own. `withTransaction` rejects with the error that ended the transaction.

### Changed

- Statements of one transaction run one at a time. `ExpoSqliteDatabase` and the connection it passes to the callback need `isInTransactionAsync`, which expo-sqlite has.
- A statement that starts after the callback has settled fails with `storage_closed`.
- A statement that fails after the callback resolved, or a nested transaction that is still open then, rolls the transaction back.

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

- `expoSqlitePartitionStorage` returns the lifecycle hooks that count unsent changes in a closed file and
  delete it.
- `deleteExpoSqliteDatabase` deletes a database with its `-wal` file and succeeds when it is already gone.
  **Action:** use it in your `erase` hook instead of `SQLite.deleteDatabaseAsync`, which leaves the `-wal`
  file of a crashed app on the device and rejects when the file is missing.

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

- 89a2d0a: `SqliteTransaction.transaction(work)` now nests instead of rejecting. It runs `work` in a `SAVEPOINT` on the same handle without waiting on the per-file queue, releases it when `work` resolves, and rolls back to it when `work` rejects, so only the nested statements and schema changes are undone and the same error reaches the caller. The enclosing transaction rolls back too unless the caller catches that error. While a nested transaction is open, statements and `transaction()` on an enclosing context reject with a `TypeError`.

  Break: `SqliteTransaction.transaction` changes from `(work) => Promise<never>` to `<TResult>(work: (transaction: SqliteTransaction) => Promise<TResult> | TResult) => Promise<TResult>`. Code that relied on a nested call rejecting, or that typed its forwarding method as returning `Promise<never>`, must change.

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

- f57396c: Add the `@baukit/data-contracts-expo-sqlite/testing` entry point for Node unit tests on the built-in `node:sqlite` (Node 24 or later, no new dependency). `NodeSqliteDatabase` implements the Expo statement methods this adapter calls, on a file path it owns or one you pass in. Exclusive transactions open a second connection to the same file, as on the device, so an overlapping root write fails with `database is locked`, and foreign keys stay off on every connection. `createSqliteMigrationConformanceTests(adapter)` returns framework-neutral cases that check a product migration runner for fresh installs, upgrades, restarts, complete rollback of a failed step, and refusal of a database migrated by a newer build.

  Export `ExpoSqliteDatabase`, the part of an Expo `SQLiteDatabase` the adapter calls. The `ExpoSqliteStore` constructor now accepts that type instead of `SQLiteDatabase`, so an Expo database still fits.

  No breaking changes.

- c795f17: Serialize Expo SQLite operations per database file. Root record, key/value, and schema-metadata calls, `initialize()`, `withTransaction()`, and `close()` now run one at a time in call order on one queue shared by every adapter store on the same `databasePath`, so a root statement can no longer overlap an exclusive transaction and fail with `database is locked`. Transaction-context work stays on the transaction connection. Lock errors still reach the caller unchanged; nothing is retried.

  Breaking changes:

  - `SqliteRecordStore`, `SqliteKeyValueStore`, and `SqliteSchemaMetadataStore` constructors take `(database, namespace)` only. The third `assertAvailable` argument is removed, and `database` must expose `databasePath` (an Expo `SQLiteDatabase` does).
  - `ExpoSqliteStore.records`, `.keyValues`, and `.schemaMetadata` are typed as the `RecordStore`, `KeyValueStore`, and `SchemaMetadataStore` contracts. Their per-store `initialize()` is no longer part of the public type; call `ExpoSqliteStore.initialize()`.
  - A transaction accepted before `close()` now runs before the adapter closes instead of failing with `storage_closed`.
  - `close()` returns the same promise to every caller. A failed close keeps rejecting with the same error instead of resolving on the next call.
  - A root call made from inside a `withTransaction` callback on a store for the same file now waits forever instead of failing with `database is locked`. Use the transaction context inside the callback.
  - A product wrapper that queued root operations and transactions around the adapter becomes redundant; remove it after pinning this release.

- d4aca9d: Add `ExpoSqliteConnection`, a raw SQL connection for a product's own schema and migration runner. `exec`, `run`, `get`, and `all` bind parameters as `expo-sqlite` does. Root statements, `transaction(work)`, and `close()` share the per-file queue with `ExpoSqliteStore` and the root stores, so a root statement issued during another caller's transaction runs after it instead of joining it. `transaction(work)` runs `BEGIN IMMEDIATE` on the supplied handle, commits when `work` resolves, and rolls back when `work` or the commit rejects. The transaction context's `transaction()` always rejects with a `TypeError`, and its statements reject with `storage_closed` once it settles. The connection runs `PRAGMA foreign_keys = ON` before its first statement, so foreign keys stay enforced inside transactions. `close()` closes the handle only with `{ closeDatabase: true }`. New types: `ExpoSqliteConnectionOptions`, `SqliteStatements`, and `SqliteTransaction`.

  `ExpoSqliteStore` now shares its queueing, close, and transaction-context code with the connection. Its behavior is unchanged.

  Behavior change for code that shares a handle: the first statement of an `ExpoSqliteConnection` turns foreign keys on for that handle, so `ExpoSqliteStore` and root stores on the same handle run with foreign keys on from then on. The adapter's own tables have no foreign keys.

  No breaking changes.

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

- First public release of `@baukit/data-contracts-expo-sqlite`.
