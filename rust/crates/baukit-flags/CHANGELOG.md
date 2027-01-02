# Changelog

All notable changes to `baukit-flags` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

## [0.53.0] - 2026-12-29

## [0.52.0] - 2026-12-25

### Changed

- `FlagdOfrep` names its configured host in telemetry.

## [0.51.4] - 2026-12-23

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

## [0.51.0] - 2026-12-18

## [0.50.0] - 2026-12-17

## [0.49.3] - 2026-12-17

## [0.49.2] - 2026-12-16

## [0.49.1] - 2026-12-16

## [0.49.0] - 2026-12-15

## [0.48.0] - 2026-12-14

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

## [0.46.0] - 2026-12-14

## [0.45.0] - 2026-12-13

## [0.44.0] - 2026-12-12

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

### Added

- `FlagPort` with typed defaults, an `EvaluationContext` and OpenFeature-shaped `FlagResult` details.
- `StaticFlags` (pairs, a flagd flag file, `BAUKIT_FLAG_*` overrides) and `FlagdOfrep` (flagd's OFREP endpoint
  through `baukit-egress`), selected by the `Flags` enum.
- A `feature_flag.evaluation` span event and the `baukit_feature_flag_evaluations_total{key,variant,reason}` counter
  for every evaluation.
