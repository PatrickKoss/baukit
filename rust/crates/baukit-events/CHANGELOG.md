# Changelog

All notable changes to `baukit-events` are documented here.

## [Unreleased]

## [0.56.0] - 2027-01-02

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

## [0.53.0] - 2026-12-29

## [0.52.0] - 2026-12-25

## [0.51.4] - 2026-12-23

### Fixed

- A decimal with 16 or 17 digits keeps its exact value when an event envelope is read from JSON. Before, a build without `baukit-test` could read it one step off.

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

- Breaking: the event envelope rejects NUL characters. An `eventId` with one is `event_id_invalid`, and a `userId` with one is `EventShapeError::UserId`. PostgreSQL cannot store either, so a receiver answered 503 and the sender retried an event that could never pass.

## [0.44.0] - 2026-12-12

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

## [0.42.0] - 2026-12-11

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

## [0.37.0] - 2026-12-03

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

- Breaking: `EventEnvelope` gains an optional `traceparent`. Parsing rejects a value that is not a W3C version 00 traceparent with `EventShapeError::Traceparent`. Envelopes without the field parse as before.

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

## [0.33.0] - 2026-11-28

## [0.32.0] - 2026-11-27

## [0.31.0] - 2026-11-26

### Changed

- `EventEnvelope` serializes `occurredAt` truncated to the millisecond, so its own output parses again; before, a `Timestamp::now()` envelope serialized nanoseconds that the parser rejects. New `wire_instant` truncates the same way for code that compares an envelope with its parsed JSON.
- Deserializing an `EventEnvelope` enforces the wire shape the TypeScript schema already enforced: no unknown fields, `userId` of 1 to 255 characters without edge whitespace, `sourceApp` matching `^[a-z][a-z0-9_-]{0,31}$`, at most 32 payload keys matching `^[a-z][a-zA-Z0-9]{0,63}$`, and `occurredAt` as `YYYY-MM-DDTHH:MM:SS[.fff]Z`.
- New `EventValidationCode::EventInFuture` (`event_in_future`) when `occurredAt` is more than `MAX_EVENT_CLOCK_SKEW_SECONDS` (300) ahead. Exhaustive matches need the new arm. See [docs/migrations/boundary-hardening.md](../../../docs/migrations/boundary-hardening.md).

## [0.30.6] - 2026-11-26

## [0.30.5] - 2026-11-26

## [0.30.4] - 2026-11-25

## [0.30.3] - 2026-11-24

## [0.30.2] - 2026-11-24

## [0.30.1] - 2026-11-24

## [0.30.0] - 2026-11-23

## [0.29.0] - 2026-11-23

## [0.28.8] - 2026-11-22

## [0.28.7] - 2026-11-22

## [0.28.6] - 2026-11-22

## [0.28.5] - 2026-11-22

## [0.28.4] - 2026-11-19

## [0.28.3] - 2026-11-19

## [0.28.2] - 2026-11-18

## [0.28.1] - 2026-11-18

## [0.28.0] - 2026-11-17

- BREAKING: chrono is replaced by jiff 1.0. `EventEnvelope::occurred_at` and the `now` argument of `validate_event_envelope` are `jiff::Timestamp`. Serialized envelopes keep RFC 3339 strings. See the type mapping in `cli/CHANGELOG.md`.

## [0.27.4] - 2026-11-17

## [0.27.3] - 2026-11-17

## [0.27.2] - 2026-11-17

## [0.27.1] - 2026-11-17

## [0.27.0] - 2026-11-17

## [0.26.7] - 2026-11-17

## [0.26.6] - 2026-11-17

## [0.26.5] - 2026-11-17

## [0.26.4] - 2026-11-16

## [0.26.3] - 2026-11-16

## [0.26.2] - 2026-11-16

## [0.26.1] - 2026-11-16

## [0.26.0] - 2026-11-16

## [0.25.2] - 2026-11-13

## [0.25.1] - 2026-11-13

## [0.25.0] - 2026-11-13

## [0.24.0] - 2026-11-12

## [0.23.0] - 2026-11-12

## [0.22.0] - 2026-11-11

## [0.21.0] - 2026-11-10

## [0.20.0] - 2026-11-10

## [0.19.2] - 2026-11-08

## [0.19.1] - 2026-11-08

## [0.19.0] - 2026-11-07

## [0.18.3] - 2026-11-07

## [0.18.2] - 2026-11-06

## [0.18.1] - 2026-11-05

## [0.18.0] - 2026-11-05

## [0.17.1] - 2026-11-03

## [0.17.0] - 2026-11-02

## [0.16.0] - 2026-11-02

## [0.15.0] - 2026-11-02

## [0.14.1] - 2026-11-01

## [0.14.0] - 2026-11-01

## [0.13.0] - 2026-10-31

## [0.12.2] - 2026-10-31

## [0.12.1] - 2026-10-31

## [0.12.0] - 2026-10-30

## [0.11.3] - 2026-10-28

## [0.11.2] - 2026-10-28

## [0.11.1] - 2026-10-24

## [0.11.0] - 2026-10-22

## [0.10.32] - 2026-10-21

## [0.10.31] - 2026-10-20

- Release the coordinated baukit 0.10.31 train.

## [0.10.30] - 2026-10-20

- Release the coordinated baukit 0.10.30 train.

## [0.10.29] - 2026-10-15

## [0.10.28] - 2026-10-14

## [0.10.27] - 2026-10-14

## [0.10.26] - 2026-10-13

## [0.10.25] - 2026-10-13

## [0.10.24] - 2026-10-13

## [0.10.23] - 2026-10-12

## [0.10.22] - 2026-10-12

## [0.10.21] - 2026-10-12

## [0.10.20] - 2026-10-12

## [0.10.19] - 2026-10-11

## [0.10.18] - 2026-10-11

## [0.10.17] - 2026-10-11

## [0.10.16] - 2026-10-11

## [0.10.15] - 2026-10-11

## [0.10.14] - 2026-10-11

## [0.10.13] - 2026-10-10

## [0.10.12] - 2026-10-10

## [0.10.11] - 2026-10-10

## [0.10.10] - 2026-10-10

## [0.10.9] - 2026-10-10

## [0.10.8] - 2026-10-09

## [0.10.7] - 2026-10-09

## [0.10.6] - 2026-10-09

## [0.10.5] - 2026-10-08

## [0.10.4] - 2026-10-08

## [0.10.3] - 2026-10-08

## [0.10.2] - 2026-10-08

## [0.10.1] - 2026-10-08

## [0.10.0] - 2026-10-08

## [0.9.0] - 2026-10-07

## [0.8.0] - 2026-10-07

## [0.7.4] - 2026-10-06

## [0.7.3] - 2026-10-05

## [0.7.2] - 2026-10-04

## [0.7.1] - 2026-10-04

## [0.7.0] - 2026-10-04

### Changed

- Use caret requirements for third-party Rust dependencies so products can take compatible
  updates. Keep Baukit crate versions exact.

## [0.6.0] - 2026-10-02

## [0.5.2] - 2026-09-30

## [0.5.1] - 2026-09-29

## [0.5.0] - 2026-09-28

### Changed

- Break: `EventEnvelope` serializes camelCase field names while staying schema version 1:
  `event_id`, `user_id`, `occurred_at`, `source_app`, and `schema_version` are now `eventId`,
  `userId`, `occurredAt`, `sourceApp`, and `schemaVersion`. `type` and `payload` are
  unchanged. Payload keys in the shared fixtures are camelCase.
- Break: `IngestOutcome` serializes `ledger_entry_id` as `ledgerEntryId`.

## [0.4.0] - 2026-09-12

## [0.3.0] - 2026-09-04

## [0.2.1] - 2026-09-03

## [0.2.0] - 2026-09-03

## [0.1.2] - 2026-09-01

## [0.1.1] - 2026-09-01

## [0.1.0] - 2026-08-25

### Added

- First public release of `baukit-events`.
