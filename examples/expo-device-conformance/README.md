# Expo device conformance (SQLite, Hermes vectors, notifications, and keyboard)

This Expo SDK 57 app combines the SQLite contract suite, Hermes vector suite, and
`expo-notifications` permission/scheduling conformance into one native build and one
emulator or Simulator session. The same build also shows the keyboard probe screens, and on iOS the dialogs.

- **Real Expo SQLite conformance (`@baukit/data-contracts-expo-sqlite`).** Mirrors every case
  registered by `@baukit/data-contracts/vitest` (key/value, record CRUD, record batches and prefixes, transactions, per-file
  operation queues, `ExpoSqliteConnection` savepoints and foreign keys, rows that a constraint refuses, storage redaction and
  schema metadata, account-identity partition isolation with `expo-crypto` SHA-256, differential
  checks, and database reopening).
- **Shared Hermes vectors (`@baukit/localization-core/vectors`, `@baukit/notifications-core/vectors`).**
  Runs all `fixtures/zoned-time/vectors-v1.json` checks (152) and
  `fixtures/notifications/plan-vectors-v1.json` checks (88) inside Hermes and reports any
  disagreement with `BAUKIT_HERMES_VECTOR_MISMATCH`.
- **Real `expo-notifications` conformance (`@baukit/notifications-expo`).** Verifies owned
  notification scheduling, replacement, idempotent reruns, clearing, foreign/prefix-sibling
  isolation when granted, and `permission_denied` handling with leftover cleanup when denied.

- **Keyboard probe on Android (`@baukit/a11y-core/native`).** The link
  `baukit-conformance://keyboard/<page|modal|dialog|middle>/<on|off>` opens one screen with text
  fields, with or without `KeyboardAwareView`. `scripts/expo_keyboard_probe.py` opens the keyboard
  and compares the bounds of each field and button with the keyboard's frame. It taps submit once,
  closes the keyboard and expects the frames from before. It repeats this after a rotation and, for
  the dialog, on a short screen with large text. Each screen has to fail without the wrapper.
  The layouts `group` and `list` show a field that grows with its text, in a `KeyboardGroup` with the
  button below it, once in a `KeyboardAwareScrollView` and once in a `FlatList`. The button
  `add-above` adds content above the field. The script focuses the field, adds three lines and adds
  content above, and after each step the field and its button must be above the keyboard. Then it
  scrolls to the top by hand and types one character, which must bring the whole group back, and adds
  one more line. With `off` every one of these checks must fail. The probe runs `off`
  only for `group`, because without the wrappers both layouts are plain scroll views.
- **Keyboard group on iOS.** `maestro/keyboard-group.yaml` does the same steps on the layout `group`,
  first `off`, then `on`. iOS asks before it opens a link, so the run script leaves the link in the
  app's `conformance-link.txt`. The page writes its scroll offset, the frames of the field and the
  button and the keyboard's top edge to the result file whenever one of them changes, and shows the
  current step as text for Maestro. `scripts/expo_ios_keyboard_probe.py` judges these numbers and
  prints them in every run. With `off` every check must fail. The recorded samples and a screenshot
  are in `artifacts/keyboard-group-*`.
- **Dialogs on iOS (`@baukit/a11y-core/native`).** `maestro/dialogs.yaml` opens a form and then a question
  about it, four times in one launch. With `Dialog` the question follows the form or sits inside it,
  and afterwards the page takes taps again. With the plain `Modal` of React Native 0.86 the flow expects
  its two faults: a question beside the form never appears, and after a nested question closes together
  with the form, the page takes no taps. When an upgrade of React Native mends a fault, the flow fails
  at that step.

On Linux with Temurin 25.0.4.1+1 and KVM available:

```sh
make expo-device-conformance
```

The Android run boots one ephemeral emulator, builds and installs one debug APK, starts Metro once,
grants `POST_NOTIFICATIONS` for the first launch (Hermes vectors + SQLite + notifications granted),
and revokes it with `user-fixed` for the second launch (Hermes vectors + notifications denied).
Then it runs the keyboard probe. Diagnostics are kept in `artifacts/`. Set `METRO_PORT` to move Metro off 8081.

`EXPO_PUBLIC_BAUKIT_SQLITE_BENCH=1 make expo-device-conformance` also times first loads, `applyPulledRows` and
full resync swaps with 5,000 and 38,000 rows, each once in a new database without encryption. The
`BAUKIT_SQLITE_BENCH` lines are in `artifacts/result-granted.txt`. The app is a debug build, so compare the
lines with each other and not with a release build. The bench shares the 240 seconds of the first launch.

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

## Entry test for an Android engine

`src/engine-entry/` is a second app in the same native build. It asks a local test server at its start and
shows a spinner until the server answers. `scripts/android-engine-entry-test.sh` builds it with its JavaScript
bundle inside and runs one Maestro flow per check from `maestro/engine/`. The checks are timers, animation
frames, text input, `openLink`, back, airplane mode, restarts with and without data, SQLite, Hermes vectors,
local notifications, and a first screen whose spinner never ends.

```sh
scripts/android-engine-entry-test.sh google
BAUKIT_ENGINE_ENTRY_CGROUP_PARENT=tests.slice scripts/android-engine-entry-test.sh apksim
```

`build` builds only the APK, which you can pass as the last argument on another host. The run prints a `PASS` or
`FAIL` line per check and keeps them with the logs in `artifacts/engine-entry/<engine>/`. It exits with 1 when a
check fails. Timers and animation frames decide: without them the mobile tests cannot run on the engine.
apksim runs in a container without a way out, with 4 cores and 6 GiB, in the slice you name. It uses
the image that `bash templates/mobile/mobile/scripts/qa/android-apksim-image.sh build` builds once per host,
with Maestro and `adb` inside.

apksim 0.110.0 breaks characters above U+FFFF, such as emoji, in text between the app and Expo modules. Two
cases of the `sqlite` check need them. The run prints that check as `KNOWN` and passes when exactly these two
fail. It fails when another case fails, and also when the check passes again, so the entry goes away with the
fault. Use google for a check that needs such text.

A check prints its steps as `app: GET /step?...` in its log, so the last line of a failed run names the step
that did not end.
