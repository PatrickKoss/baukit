# Expo device conformance (SQLite, Hermes vectors, and notifications)

This Expo SDK 57 app combines the SQLite contract suite, Hermes vector suite, and
`expo-notifications` permission/scheduling conformance into one native build and one
emulator or Simulator session.

- **Real Expo SQLite conformance (`@baukit/data-contracts-expo-sqlite`).** Mirrors every case
  registered by `@baukit/data-contracts/vitest` (key/value, record CRUD, transactions, per-file
  operation queues, `ExpoSqliteConnection` savepoints and foreign keys, storage redaction and
  schema metadata, account-identity partition isolation with `expo-crypto` SHA-256, differential
  checks, and database reopening).
- **Shared Hermes vectors (`@baukit/localization-core/vectors`, `@baukit/notifications-core/vectors`).**
  Runs all `fixtures/zoned-time/vectors-v1.json` checks (152) and
  `fixtures/notifications/plan-vectors-v1.json` checks (88) inside Hermes and reports any
  disagreement with `BAUKIT_HERMES_VECTOR_MISMATCH`.
- **Real `expo-notifications` conformance (`@baukit/notifications-expo`).** Verifies owned
  notification scheduling, replacement, idempotent reruns, clearing, foreign/prefix-sibling
  isolation when granted, and `permission_denied` handling with leftover cleanup when denied.

On Linux with Temurin 25.0.4.1+1 and KVM available:

```sh
make expo-device-conformance
```

The Android run boots one ephemeral emulator, builds and installs one debug APK, starts Metro once,
grants `POST_NOTIFICATIONS` for the first launch (Hermes vectors + SQLite + notifications granted),
and revokes it with `user-fixed` for the second launch (Hermes vectors + notifications denied).
Diagnostics are kept in `artifacts/`. Set `METRO_PORT` to move Metro off 8081.

On a Mac with Xcode 26.6 or newer, CocoaPods, stock `/bin/bash`, and the pinned Maestro installed by
`templates/mobile/mobile/scripts/qa/install-maestro.sh`:

```sh
./examples/expo-device-conformance/scripts/run-ios.sh
```

`simctl privacy` does not support notification permissions, so `maestro/answer-prompt.yaml` taps
`Allow` for the first launch (Hermes vectors + SQLite + notifications granted), then erases the
Simulator before the second launch where it taps `Don't Allow` (Hermes vectors + notifications
denied). The build enables `RCT_USE_PREBUILT_RNCORE=1` and `RCT_USE_RN_DEP=1` by default, honors
`BAUKIT_IOS_DERIVED_DATA`, and uses `ccache` when on `PATH` unless `BAUKIT_NO_CCACHE` is set.
