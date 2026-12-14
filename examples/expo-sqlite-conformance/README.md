# Expo SQLite device conformance

This Expo SDK 57 app executes the cases from the shared
`@baukit/data-contracts/vitest` suites against the real
`@baukit/data-contracts-expo-sqlite` adapter. A tiny native runner mirrors the
Vitest cases because Vitest itself requires Node and cannot run inside React
Native. It also proves database creation and reopening, namespace isolation,
malformed-row redaction, rollback, and schema-metadata upgrades.
Three cases issue root record, key/value, and schema-metadata calls against an
exclusive transaction in both arrival orders, including two stores that share
one database handle. Without the adapter's per-file operation queue they fail
with `database is locked` or read uncommitted state.
Five cases run `ExpoSqliteConnection` on the same handle: a root write issued
during another caller's transaction stays out of it, foreign keys and
`ON DELETE CASCADE` hold inside a transaction, a failed step rolls back its
schema changes, nested transactions run as savepoints without waiting on the
file queue, and the connection and an `ExpoSqliteStore` on one file wait for
each other in both arrival orders.
The native runner also opens distinct SHA-256-derived database files for an
offline E→F→E switch and proves record/outbox isolation, close-before-open,
memory reset, corrupt-registry blocking, terminal
session expiry, and server-subject mismatch behavior. It deletes a signed-out
account, checks that no file of it stays in the SQLite directory, and deletes it
again. Expo Crypto is injected
as the React Native SHA-256 implementation.

On Linux with Temurin 25.0.4.1+1 and KVM available:

```sh
make expo-sqlite-conformance
```

The target installs the pinned Android API 36 command-line tools and emulator
under `$HOME/Android/Sdk`, boots an ephemeral headless emulator, builds and installs
the debug app, starts Metro, and fails unless the app writes
`BAUKIT_SQLITE_CONFORMANCE_PASS` to `files/conformance-result.txt` in its data
directory. The script deletes that file before it starts the app. Diagnostics are retained in `artifacts/`.
Set `METRO_PORT` to run Metro on a host port other than 8081. The script maps the device's fixed
`localhost:8081` debug endpoint to that host port with `adb reverse`.

On a Mac with Xcode 27.2, CocoaPods and bash 5:

```sh
./examples/expo-sqlite-conformance/scripts/run-ios.sh
```

The run builds the debug app, creates its own Simulator, starts Metro on port 8081 and waits for the
same marker. It reads `Documents/conformance-result.txt` from the app's data container. It fails
when the app crashes, and it stops Metro and deletes the Simulator on exit. Set
`BAUKIT_IOS_DEVICE_TYPE` to use a device type other than `iPhone 17`, and
`BAUKIT_IOS_RESULT_SECONDS` to change how long the run waits for the result.

Baukit's CI runs it on a hosted Mac when a relevant path changes. On Linux the script fails, so a
Linux result never counts as an iOS pass.
