# @baukit/sync-client

## Unreleased

## 0.56.0

### Minor Changes

- Release the coordinated baukit 0.56.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/api-runtime@0.56.0
  - @baukit/async@0.56.0
  - @baukit/data-contracts@0.56.0
  - @baukit/localization-core@0.56.0
  - @baukit/type-guards@0.56.0

## 0.55.0

### Added

- `@baukit/sync-client/requests` (`createRequestQueue`, `countUnsentRequests`) adds a stored queue for single requests made offline, with a conformance kit in `@baukit/sync-client/requests/conformance` (`createRequestQueueConformanceTests`).
- `SyncStatusStore.setPendingCount` sets the pending count directly.

### Fixed

- `package.json` declares `@baukit/type-guards` in `dependencies`, which `transport.ts` already imported.

### Minor Changes

- Release the coordinated baukit 0.55.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/api-runtime@0.55.0
  - @baukit/async@0.55.0
  - @baukit/data-contracts@0.55.0
  - @baukit/localization-core@0.55.0
  - @baukit/type-guards@0.55.0

## 0.54.0

### Changed

- The conformance suite records the swap of a full resync in its trace so the `ClientSync` model checks it.
- Documentation notes that `pendingCount` can be 0 while a change waits, and to count the outbox before a sign-out.

### Minor Changes

- Release the coordinated baukit 0.54.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.54.0
  - @baukit/localization-core@0.54.0

## 0.53.0

### Added

- The conformance suite has two more cases for adapters with `fullResync.swap`, one for a newer server row after a refused edit and one for a first load after a push. An adapter that copied the old README sample fails the first.
- The conformance suite has three cases for a full resync that swaps all rows in one transaction, with unsent changes, a failure before the commit and refused rows. They run when `fullResync` has the new optional `swap`.
- The conformance kit has a case for an edit that waits while a page brings another row with the same time. The device keeps its edit until the server answers, and afterwards both devices show the row of the server. The device either records the refusal or sends the edit with a later time. The adapter interface is unchanged. A product with its own adapter can see this case fail after the upgrade.

### Changed

- **Breaking:** `SyncStatusSnapshot.refusedRows` counts refused rows apart from a failed sync, with `needsUpdate` and `waiting` for the two groups, `SyncStatusSink` has `setRefusedRows`, and the conformance adapter needs `refusedRows`.
- `@baukit/sync-client/messages` has a text for rows that need a newer app and one for rows that wait for other data, in English, German and Spanish. `refusedRowTexts` picks the one to show. The entry needs `@baukit/localization-core`.

### Fixed

- A retry after a failed first pull no longer sets `initialPullStatus` back to `pulling`. `deriveInitialSyncState` stays at `offline-cached` or `sync-error-cached` until a run succeeds. Before, a start page shown for `syncing` covered the app again on every retry. `resumeAfterAuth` sets `initialPullStatus` to `uninitialized` while no run has succeeded, so the first pull after a new sign-in shows the start page as before.
- The scheduler waits at most 60 s for `SyncRateLimitError.retryAt`, the limit of its backoff. Before, a wrong date in `Retry-After` or a device clock that was set back stopped a triggered sync for that long. A longer `Retry-After` is now asked again after 60 s, within the 5 retries. `defaultSyncRetryDelayMs` has the same limit. If you copied `delayMs` from the README, add `Math.min`.

### Minor Changes

- Release the coordinated baukit 0.53.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.53.0
  - @baukit/localization-core@0.53.0

## 0.52.0

### Added

- The conformance kit has five cases for a refused edit of a pulled row. They fail for a client that settles the edit without taking the server's row: with a clock behind the pulled row (an edit and a deletion), after a pull that brought a newer row or a tombstone, and when the client already has the revision of the server's row. With `fullResync`, one more case fails for a client whose reset waits until every refused edit is resolved. The adapter interface is unchanged. A product with its own adapter can see these cases fail after the upgrade.

### Fixed

- A sync request that reaches its time limit says so on a phone also when the app passes its own `request`. Before, the error could name only an abort, because React Native drops the reason of an abort.

### Minor Changes

- Release the coordinated baukit 0.52.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.52.0

## 0.51.4

### Fixed

- A follow-up that is requested while a run ends starts a run. Before, the edit waited for the next interval, up to 5 minutes by default.
- `createExpoSyncEnvironment` syncs as soon as the device has a connection again. Only `isConnected: false` counts as offline. Before, `isInternetReachable: false` did too, but on Android that value is false whenever the system cannot reach its own probe hosts, also while your server answers. An unknown state is not offline either. A sync still starts when `isInternetReachable` goes from false to true on an open connection, at most once per 30 seconds. A mock of `expo-network` in your tests needs `addNetworkStateListener`.

### Patch Changes

- Release the coordinated baukit 0.51.4 train.
- Updated dependencies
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

- Breaking: if you serve a sync pull pass with your own server code, `checkPassCursor` and `pagePassHorizon`
  take a `CursorPosition` as well as a number. With `withinRevision: true`, a cursor inside the horizon's
  revision is below the horizon, as in `baukit_sync`. Pass the position of a `(revision, id)` cursor, not only
  its revision. Clients need no change.

### Patch Changes

- The conformance case `a page pulled before an accepted push does not bring the old row back` lets the client
  read the row before it edits it. Before, a server that checks revisions failed the case, because it refuses a
  change to a row the client has not read.
- The README says what a client does with a row that the server refuses with `remote_too_far_ahead`: settle it
  as a rejection, then reset the clock before it stamps the change again.
- `SyncScheduler` syncs at once when `stop()` and `start()` happen while a run is active or waits for its
  retry. Before, the `start()` joined the old run, and when that run failed nothing synced until the next
  trigger. A run that ends after `stop()` no longer schedules a retry.

### Minor Changes

- Release the coordinated baukit 0.47.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/async@0.47.0

## 0.46.0

### Minor Changes

- The conformance kit has two new cases: a page pulled before an accepted push must not bring the old row
  back, and a newer server row must arrive when the answer to a push was lost. See
  `docs/migrations/sync-conformance-cases.md`.
- `traceSyncConformance` wraps a conformance adapter so that every case writes a trace for the TLA+ model
  `ClientSync`.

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

- Tests: an `fc.commands` model test runs a client loop built on `rankPushBatch` and the pull-pass helpers over Dexie and memory stores.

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

- Breaking: `SyncTransport.request` and `SyncPrebuiltRequest` resolve to `unknown` instead of a caller-named `T`. The type was not checked at runtime, and a product's request function had to cast `JSON.parse(body) as T`, which the lint rejects. Narrow the result with a guard from `@baukit/type-guards`: replace `transport.request<{ sessionId: string }>(path, options)` with `const value = await transport.request(path, options)` and a guard such as `isRecord(value) && isString(value.sessionId)`. A request function now returns the parsed body without a cast.

### Patch Changes

- Release the coordinated baukit 0.41.1 train.
- Updated dependencies
  - @baukit/async@0.41.1

## 0.41.0

- Errors that replace a caught error keep it in `cause`.
- New dependency `@baukit/async`. Failures that were dropped silently now go through `ignoreFailure`, so `reportIgnoredFailures` can show them.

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

- Add `checkPassCursor`, `pagePassHorizon`, `PASS_HORIZON_FIELD` and `FULL_RESYNC_CURSOR`, the resync-pass rules of `baukit_sync::horizon`, tested against the shared `fixtures/sync/pull-pass-v1.json`. A client stores each page's `horizonRevision` with its cursor and sends it back, so a rebuild with more than one page below the purge horizon finishes instead of restarting at every second page.
- The `fullResync` conformance cases add a rebuild across more than one page below the horizon. An adapter whose cursor drops `horizonRevision` now fails it.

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

### Fixed

- `defaultSyncRetryDelayMs` returns `null` for errors that are not a retryable `SyncTransportError`, so the scheduler no longer retries local failures such as `PersistenceIdentityMismatchError`, `HybridLogicalClockError` or `SyncLocalApplyError`. Custom transports must throw `SyncNetworkError` or another retryable `SyncTransportError` for failures worth retrying.

### Minor Changes

- Release the coordinated baukit 0.33.0 train.

## 0.32.0

- Breaking: the scheduler retries failed runs by default, up to 5 times, honouring `SyncRateLimitError.retryAt`, skipping a non-retryable `SyncTransportError`, and otherwise using full jitter from 1 s up to 60 s. The policy is exported as `defaultSyncRetryDelayMs`. Pass `retry: false` for the old behaviour.
- Online and foreground triggers wait a random 0 to 5 s and collapse into one run, and interval ticks land within 10% of `intervalMs`. `random` sets the jitter source and `now` the clock.

### Minor Changes

- Release the coordinated baukit 0.32.0 train.

## 0.31.0

- Breaking: `observe` rejects remote timestamps more than 24 hours ahead (`maxDriftMs`), and corrupt stored HLC state restarts at physical time.
- Add `nowStep`, `observeStep` and `validateClientTimestamp`. Ticks are serialized across tabs with Web Locks.
- `rankPushBatch` no longer merges entities whose type and id concatenate to the same key, and outcome validation rejects extra outcomes.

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

- Release the coordinated baukit 0.14.0 train.
- 165c1de: Breaking: the sync snapshot drops `lastSyncAt`, `setError` and the positional `hydrate` overload are gone, and conformance adapters must provide `pendingId` and `applySubmittedBatchOutcome`. `markAcknowledged` and `recordRejected` are no longer called; delete them from adapters.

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

### Patch Changes

- Release the coordinated baukit 0.10.20 train.

## 0.10.19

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

### Patch Changes

- Release the coordinated baukit 0.7.3 train.

## 0.7.2

### Patch Changes

- Release the coordinated baukit 0.7.2 train.

## 0.7.1

### Patch Changes

- Release the coordinated baukit 0.7.1 train.

## 0.7.0

### Minor Changes

- Release the coordinated baukit 0.7.0 train.

## 0.6.0

### Minor Changes

- be675db: Raised peer floors to the versions Baukit now tests against. `@baukit/ui-tokens` takes ESLint 10 (`eslint ^10.11.0`), so products can leave ESLint 9. The Expo SDK 57 peers are `react-native ^0.86.3`, `expo-auth-session ^57.0.13`, `expo-secure-store ^57.0.4`, `expo-web-browser ^57.0.3`, `expo-sqlite ^57.0.3`, `expo-notifications ^57.0.21`, and `expo-network ^57.0.2`. `@baukit/data-contracts-dexie` needs `dexie ^4.4.6`.
- Release the coordinated baukit 0.6.0 train.

## 0.5.2

### Patch Changes

- Release the coordinated baukit 0.5.2 train.

## 0.5.1

### Patch Changes

- Release the coordinated baukit 0.5.1 train.
- a39abd7: `SyncScheduler` retries failed runs when given `retry: { maxRetries, delayMs, onRetryScheduled? }`. `delayMs(error, retryIndex)` returns the wait in milliseconds or `null` for no retry; `fullJitterBackoffMs` from `@baukit/api-runtime/backoff` is the Baukit policy to pass in, so the root entry keeps no runtime dependencies. The retry index restarts after a success. Any trigger during the wait ends it and restarts the index: `trigger()`, the interval, foreground, or connectivity. `stop()` ends the wait without another run, and a wait that ends while backgrounded runs nothing. A bad delay or a throwing `delayMs` reaches `onError` and ends the retries. The constructor throws a `RangeError` for a `maxRetries` that is not a non-negative integer. New types: `SyncSchedulerRetryOptions` and `SyncSchedulerRetry`. Without `retry`, behavior is unchanged.

  `trigger()` during a run no longer only joins it: when the run is waiting to retry, the wait ends. This applies only with `retry` set.

## 0.5.0

### Minor Changes

- 4793121: Move wire names to camelCase to match the Baukit HTTP APIs.

  Breaking changes:

  - `@baukit/api-runtime`: `parseApiErrorEnvelope` reads only `error.requestId`. An envelope that carries `request_id` and no `requestId` is no longer an `ApiError`. `ApiErrorEnvelope.error.request_id` is now `requestId`.
  - `@baukit/events`: `EventEnvelopeSchema` and `EventEnvelope` use `eventId`, `userId`, `occurredAt`, `sourceApp`, and `schemaVersion` instead of `event_id`, `user_id`, `occurred_at`, `source_app`, and `schema_version`, and still describe schema version 1. `IngestOutcomeSchema` uses `ledgerEntryId` instead of `ledger_entry_id`. `EventPayloadSchema` accepts camelCase keys (`/^[a-z][a-zA-Z0-9]{0,63}$/`) and rejects snake_case keys.
  - `@baukit/sync-client`: `toSnakeCaseSnapshot`, `toSnakeCaseFailure`, `SnakeCaseSyncStatusSnapshot`, and `SnakeCaseSyncFailure` are removed. Read the camelCase `SyncStatusSnapshot` directly. The documented `resync_required` detail is `details.horizonRevision` and the pull page flag is `hasMore`.

- 8d268e1: Add a `default` export condition next to `import` on every export except the ESM-only `./vitest` subpaths. Jest and other CommonJS-condition resolvers now find `@baukit/*` without a `moduleNameMapper`. Each package's `test` script packs the package and resolves every export under `require` conditions from the archive.
- Release the coordinated baukit 0.5.0 train.

## 0.4.0

### Minor Changes

- Release the coordinated baukit 0.4.0 train.

## 0.3.0

### Minor Changes

- 9f0dc94: Add a persisted hybrid logical clock with JavaScript-safe encoding and shared Rust and TypeScript fixtures.
- Release the coordinated baukit 0.3.0 train.
- 4d1f0d3: Add atomic submitted-batch outcome conformance for late accepted and rejected responses.

  Add the browser scheduler environment and an explicit recovery signal callback for waking product-owned retry delays.

- 9b92f9f: Add optional tombstone-horizon and full-resync conformance callbacks and cases.

## 0.2.1

### Patch Changes

- Release the coordinated baukit 0.2.1 train.

## 0.2.0

### Minor Changes

- Add a callback-driven conformance harness for sync implementations.
- Track pull and push attempt and success timestamps, preserve typed transport
  failures, honor `Retry-After`, and validate pull pages and push results.

## 0.1.2

### Patch Changes

- Release the coordinated baukit 0.1.2 train.

## 0.1.1

### Patch Changes

- Release the coordinated baukit 0.1.1 train.

## 0.1.0

### Minor Changes

- First public release of `@baukit/sync-client`.
