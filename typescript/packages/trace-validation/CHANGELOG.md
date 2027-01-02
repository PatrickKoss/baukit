# @baukit/trace-validation

## Unreleased

## 0.56.0

### Minor Changes

- Release the coordinated baukit 0.56.0 train.

## 0.55.0

### Minor Changes

- Release the coordinated baukit 0.55.0 train.

## 0.54.0

### Minor Changes

- Release the coordinated baukit 0.54.0 train.

## 0.53.0

### Minor Changes

- Release the coordinated baukit 0.53.0 train.

## 0.52.0

### Minor Changes

- Release the coordinated baukit 0.52.0 train.

## 0.51.4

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

### Minor Changes

- Release the coordinated baukit 0.41.0 train.

## 0.40.0

### Minor Changes

- Release the coordinated baukit 0.40.0 train.

## 0.39.0

### Minor Changes

- Release the coordinated baukit 0.39.0 train.

## 0.38.0

- New package: the TypeScript emitter for TLA+ trace validation, byte for byte the same lines as `baukit-trace`.

### Minor Changes

- Release the coordinated baukit 0.38.0 train.
- 01dec45: Adds `@baukit/trace-validation`, the TypeScript emitter for TLA+ trace validation. `encodeLine` writes trace event schema v1 lines with the same bytes as the Rust crate `baukit-trace`, `NdjsonFileSink` writes `<dir>/<model>/<test>-<seed>.ndjson`, and `selectTraceSink` picks it when `BAUKIT_TRACE_DIR` is set. Take it as a dev dependency and import it only from `*.test.ts` files.
