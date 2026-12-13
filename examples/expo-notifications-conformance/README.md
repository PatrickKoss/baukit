# Hermes vectors and expo-notifications device conformance

This Expo SDK 57 app runs two checks inside Hermes on an Android emulator or
in the iOS Simulator.

- The shared vectors. `fixtures/zoned-time/vectors-v1.json` goes through
  `zonedTimeVectorChecks` from `@baukit/localization-core/vectors`, and
  `fixtures/notifications/plan-vectors-v1.json` through `notificationPlanVectorChecks` from
  `@baukit/notifications-core/vectors`. These are the same checks the packages' Vitest suites run
  on Node, so a mismatch here is a disagreement between Hermes and Node. The result lists each mismatch
  as `BAUKIT_HERMES_VECTOR_MISMATCH` with its label, actual, and expected value.
- `@baukit/notifications-expo` against real `expo-notifications`. With `POST_NOTIFICATIONS`
  granted, the app schedules owned requests, reruns the replacement with one kept, one changed,
  one removed, and one new entry, reruns it unchanged, and clears it. A foreign request and a
  request of the prefix-sibling namespace `reminders-extra` must survive every step. With the
  permission revoked, the replacement must report `permission_denied` for every entry, schedule
  nothing, and still cancel an owned request left from a granted period.

On Linux with Temurin 25.0.4.1+1 and KVM available:

```sh
make expo-notifications-conformance
```

The run script launches the app twice. Each launch writes its result to `files/conformance-result.txt`
in the app's data directory, and the script deletes that file before it starts the app. It grants `POST_NOTIFICATIONS` with `adb shell pm grant`
and waits for `BAUKIT_HERMES_VECTORS_PASS` and `BAUKIT_NOTIFICATIONS_GRANTED_PASS`. Then it
revokes the permission, marks it `user-fixed` so the runtime request answers without a prompt, and
waits for `BAUKIT_NOTIFICATIONS_DENIED_PASS`. Any `BAUKIT_NOTIFICATIONS_CONFORMANCE_FAIL` fails the
run. Emulator boot, install, and Metro come from `scripts/expo-android-conformance.sh`, which the
SQLite conformance app shares. Set `METRO_PORT` to move Metro off 8081. Diagnostics are kept in
`artifacts/`.

The app imports the fixtures from the repository through `metro.config.cjs`, which adds
`../../fixtures` to Metro's watch folders.

On a Mac with Xcode 26.6 or newer, CocoaPods, bash 5 and the Maestro version that
`templates/mobile/mobile/scripts/qa/install-maestro.sh` installs:

```sh
./examples/expo-notifications-conformance/scripts/run-ios.sh
```

`simctl` cannot set the notification permission, so the app asks for it and
`maestro/answer-prompt.yaml` taps `Allow` in the system prompt. iOS shows that prompt once, so the
script erases the Simulator before the second launch, where the flow taps `Don't Allow`. iOS can
cancel a tap, so the flow taps again while the prompt is still open, at most three times. The output
names the taps on each button. On 2026-12-13 iOS cancelled 1 of 16 taps on hosted Macs, before the
flow could repeat one. A repeated tap has not run on a Mac yet.

Both launches must report the markers above, read from `Documents/conformance-result.txt` in the
app's data container. On iOS `expo-notifications` turns a date into a countdown, so the app checks
that the countdown ends at the planned instant. The run fails when the app crashes, and it stops
Metro and deletes its Simulator on exit.

With the permission denied, iOS accepts a scheduled request and then lists none, where Android lists
it. So on iOS the denied launch checks that the list stays empty, and `replaceOwned` has no leftover
to cancel.

## No run on iOS 27

CI uses iOS 26.5 with Xcode 26.6 on the `macos-26` image. No test covers notifications on iOS 27.

On 2026-12-13 the iOS 27.0 and 27.2 Simulators on the `xcode-27` image (`xcode-27-arm64`, version
20261123.0387.2) did not answer the app's first notification call for at least three minutes after
their first boot. Stack samples show the Simulator's scheduler `dasd` waiting for itself. The prompt
then comes too late for the flow, and a second boot did not help. Others
[report the same stack](https://github.com/jsayram/nifty-outfit-nook/pull/95).

To try iOS 27 again when the image has a newer runtime, set `runs-on: xcode-27` and the Xcode 27
`DEVELOPER_DIR` of the `expo-sqlite-ios-build` job on `expo-notifications-ios-build` in
`.github/workflows/ci.yml`. Repeat the job at least three times, since the prompt can appear in time
by chance.

## Where it runs

Baukit's CI runs it on a hosted Mac when a relevant path changes. On Linux the script fails, so a
Linux result never counts as an iOS pass.

These are emulator and Simulator runs, not physical devices.
