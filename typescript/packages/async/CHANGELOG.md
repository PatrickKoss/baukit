# @baukit/async

## [Unreleased]

- `useAsyncAction` returns `runAsync`, which starts the action like `run` and resolves with an `AsyncOutcome`: `done` with the value, `failed` with the error, or `skipped` while an earlier run is pending. It never rejects, and `state` tracks the run as before.
- First release: `runInBackground`, `ignoreFailure`, `reportIgnoredFailures` and `retryableOnce`, and the React hooks `useAsyncData` and `useAsyncAction` in `@baukit/async/react`.
