# @baukit/telemetry-native

## [Unreleased]

## 0.56.0

### Minor Changes

- Release the coordinated baukit 0.56.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.56.0

## 0.55.0

### Minor Changes

- Release the coordinated baukit 0.55.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.55.0

## 0.54.0

### Minor Changes

- Release the coordinated baukit 0.54.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.54.0

## 0.53.0

### Minor Changes

- Release the coordinated baukit 0.53.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.53.0

## 0.52.0

- `installNativeErrorHandlers` reports promises that nobody caught in release builds on phones. Before, they were lost. In the web build of an Expo app it reports uncaught errors and rejected promises too. Apps change nothing. Remove your own call of `HermesInternal.enablePromiseRejectionTracker`, because the last call wins.
- In a release build a fatal error ends the app after its report was sent, or after two seconds. Before, the app ended at once and some reports never left the phone. Apps change nothing. A test that calls the global handler with `isFatal` true outside `__DEV__` must wait for the previous handler.
- `installNativeErrorHandlers` accepts a client of your own whose `captureError` throws or rejects. React Native's handler still runs, so the app shows the error or ends as before.
- Error reports go out without cookies. Before, the network layer added the ones it had stored for the server of the endpoint. The relay ignored them.

### Minor Changes

- Release the coordinated baukit 0.52.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.52.0

## 0.51.4

### Patch Changes

- Release the coordinated baukit 0.51.4 train.
- Updated dependencies
  - @baukit/telemetry-web@0.51.4

## 0.51.3

### Patch Changes

- Release the coordinated baukit 0.51.3 train.
- Updated dependencies
  - @baukit/telemetry-web@0.51.3

## 0.51.2

### Patch Changes

- Release the coordinated baukit 0.51.2 train.
- Updated dependencies
  - @baukit/telemetry-web@0.51.2

## 0.51.1

### Patch Changes

- Release the coordinated baukit 0.51.1 train.
- Updated dependencies
  - @baukit/telemetry-web@0.51.1

## 0.51.0

### Minor Changes

- Release the coordinated baukit 0.51.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.51.0

## 0.50.0

### Minor Changes

- Release the coordinated baukit 0.50.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.50.0

## 0.49.3

### Patch Changes

- Release the coordinated baukit 0.49.3 train.
- Updated dependencies
  - @baukit/telemetry-web@0.49.3

## 0.49.2

### Patch Changes

- Release the coordinated baukit 0.49.2 train.
- Updated dependencies
  - @baukit/telemetry-web@0.49.2

## 0.49.1

### Patch Changes

- Release the coordinated baukit 0.49.1 train.
- Updated dependencies
  - @baukit/telemetry-web@0.49.1

## 0.49.0

### Minor Changes

- Release the coordinated baukit 0.49.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.49.0

## 0.48.0

### Minor Changes

- Release the coordinated baukit 0.48.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.48.0

## 0.47.1

### Patch Changes

- Release the coordinated baukit 0.47.1 train.
- Updated dependencies
  - @baukit/telemetry-web@0.47.1

## 0.47.0

### Minor Changes

- Release the coordinated baukit 0.47.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.47.0

## 0.46.0

- Fix: `failOnUnexpectedConsole` accepts React's `act` warning about `VirtualizedList`. React Native updates that list from its own timer, so a random suite failed under load. The function also takes `allowed`, a list of patterns, like the one in `@baukit/telemetry-web/testing`.

### Minor Changes

- Release the coordinated baukit 0.46.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.46.0

## 0.45.0

### Minor Changes

- Release the coordinated baukit 0.45.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.45.0

## 0.44.0

### Minor Changes

- Release the coordinated baukit 0.44.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.44.0

## 0.43.2

### Patch Changes

- Release the coordinated baukit 0.43.2 train.
- Updated dependencies
  - @baukit/telemetry-web@0.43.2

## 0.43.1

### Patch Changes

- Release the coordinated baukit 0.43.1 train.
- Updated dependencies
  - @baukit/telemetry-web@0.43.1

## 0.43.0

### Minor Changes

- Release the coordinated baukit 0.43.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.43.0

## 0.42.0

### Minor Changes

- Release the coordinated baukit 0.42.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.42.0

## 0.41.1

### Patch Changes

- Release the coordinated baukit 0.41.1 train.
- Updated dependencies
  - @baukit/telemetry-web@0.41.1

## 0.41.0

- `AppErrorBoundary` reports a render error and shows a screen with a retry button. New peer dependency `react-native`.
- `failOnUnexpectedConsole` from `@baukit/telemetry-native/testing` fails a Jest test that logs an error or a warning.

### Minor Changes

- Release the coordinated baukit 0.41.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.41.0

## 0.40.0

### Minor Changes

- Release the coordinated baukit 0.40.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.40.0

## 0.39.0

### Minor Changes

- Release the coordinated baukit 0.39.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.39.0

## 0.38.0

### Minor Changes

- Release the coordinated baukit 0.38.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.38.0

## 0.37.0

- First release.

### Minor Changes

- Release the coordinated baukit 0.37.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/telemetry-web@0.37.0
