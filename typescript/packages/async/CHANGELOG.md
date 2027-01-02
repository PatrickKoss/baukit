# @baukit/async

## [Unreleased]

## 0.56.0

### Minor Changes

- Release the coordinated baukit 0.56.0 train.

## 0.55.0

### Minor Changes

- Release the coordinated baukit 0.55.0 train.

## 0.54.0

### Added

- `withTimeLimit` rejects with the exported `TimeLimitError` when the time passes, so callers tell it from a failure of the work.

### Minor Changes

- Release the coordinated baukit 0.54.0 train.

## 0.53.0

### Added

- `withTimeLimit(work, milliseconds, onLimit)` calls `onLimit` when the time passes, for example to end the work.
- `createStuckWorkWatch(milliseconds)` watches work that many callers share, with one limit from the first call.

### Minor Changes

- Release the coordinated baukit 0.53.0 train.

## 0.52.0

### Minor Changes

- Release the coordinated baukit 0.52.0 train.

## 0.51.4

### Added

- `trackNetworkConnectivity(network, onReconnect)` follows the device network state. It moved here from `@baukit/api-runtime`, which still exports it, so `@baukit/sync-client/expo` follows the same rule.
- `withTimeLimit(work, milliseconds)` rejects when `work` has not settled in time.

### Patch Changes

- Release the coordinated baukit 0.51.4 train.

## 0.51.3

### Patch Changes

- Release the coordinated baukit 0.51.3 train.

## 0.51.2

### Patch Changes

- Release the coordinated baukit 0.51.2 train.

## 0.51.1

### Patch Changes

- Release the coordinated baukit 0.51.1 train.

## 0.51.0

### Minor Changes

- Release the coordinated baukit 0.51.0 train.

## 0.50.0

### Minor Changes

- Release the coordinated baukit 0.50.0 train.

## 0.49.3

### Patch Changes

- Release the coordinated baukit 0.49.3 train.

## 0.49.2

### Patch Changes

- Release the coordinated baukit 0.49.2 train.

## 0.49.1

### Patch Changes

- Release the coordinated baukit 0.49.1 train.

## 0.49.0

### Minor Changes

- Release the coordinated baukit 0.49.0 train.

## 0.48.0

### Minor Changes

- Release the coordinated baukit 0.48.0 train.

## 0.47.1

### Patch Changes

- Release the coordinated baukit 0.47.1 train.

## 0.47.0

### Minor Changes

- Release the coordinated baukit 0.47.0 train.

## 0.46.0

- `createCallQueue` runs calls one at a time, in the order they were requested. A failed call does not stop the next.

### Minor Changes

- Release the coordinated baukit 0.46.0 train.

## 0.45.0

### Minor Changes

- Release the coordinated baukit 0.45.0 train.

## 0.44.0

### Minor Changes

- Release the coordinated baukit 0.44.0 train.

## 0.43.2

### Patch Changes

- Release the coordinated baukit 0.43.2 train.

## 0.43.1

### Patch Changes

- Release the coordinated baukit 0.43.1 train.

## 0.43.0

### Minor Changes

- Release the coordinated baukit 0.43.0 train.

## 0.42.0

### Minor Changes

- Release the coordinated baukit 0.42.0 train.

## 0.41.1

### Patch Changes

- Release the coordinated baukit 0.41.1 train.

## 0.41.0

- `useAsyncAction` returns `runAsync`, which starts the action like `run` and resolves with an `AsyncOutcome`: `done` with the value, `failed` with the error, or `skipped` while an earlier run is pending. It never rejects, and `state` tracks the run as before.

### Minor Changes

- Release the coordinated baukit 0.41.0 train.

## 0.40.0

- First release: `runInBackground`, `ignoreFailure`, `reportIgnoredFailures` and `retryableOnce`, and the React hooks `useAsyncData` and `useAsyncAction` in `@baukit/async/react`.
