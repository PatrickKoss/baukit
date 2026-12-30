# Native quality gates

**Status:** Platform contract for generated Expo SDK 57 products

Native support means more than TypeScript correctness. Config plugins, native
modules, manifests, Gradle/Xcode settings, and device storage are exercised in
layers so the quickest evidence arrives first without turning an unavailable
runner into a false pass.

## Gate layers

| Layer                    | When                                                                                | Baukit-generated default                                                       | Product responsibility                                                        |
| ------------------------ | ----------------------------------------------------------------------------------- | ------------------------------------------------------------------------------ | ----------------------------------------------------------------------------- |
| TypeScript, ESLint, Jest | Every relevant product change                                                       | Blocking `mobile` job                                                          | Add product behavior tests                                                    |
| Jest coverage thresholds | Every relevant product change                                                       | Blocking `mobile-coverage` job; floors in `mobile/jest.config.cjs`             | Raise the floors as the product grows                                         |
| Android native compile   | Pull requests and `main` changes under `mobile/` or its workflow/config             | Blocking clean Expo prebuild plus Gradle `assembleDebug`                       | Keep native plugins and configuration compilable                              |
| Maestro critical paths   | Locally during development; in CI when services and product journeys are configured | Generated Android and iOS emulator targets plus a configurable native workflow | Extend the baseline flow with stable, focused journeys and any extra fixtures |
| iOS Simulator compile    | Weekly schedule or manual dispatch                                                  | Configurable `xcode-27` job; not a Linux PR gate                               | Fund/enable the macOS runner and investigate failures                         |
| VoiceOver and TalkBack   | Before a release claims native accessibility                                        | Protocol and result format, not automation                                     | Record physical device, OS, build, operator, and findings                     |

The generated `.github/workflows/ci.yml` keeps source checks blocking. Which
jobs it contains follows the capabilities the product was generated with:
`backend`, `backend-msrv`, `api-drift`, and `docker-build` for a backend;
`web`, `web-coverage`, and the `e2e-web` browser matrix for a web app;
`mobile` and `mobile-coverage` for a mobile app; `observability-lint` always.
The
generated `.github/workflows/native.yml` is path-filtered, cancels superseded
runs, caches pnpm and Gradle downloads, uploads failure diagnostics, and makes
Android compilation blocking whenever its relevant trigger fires. Its weekly
iOS job compiles on a real macOS runner. Maestro runs in that workflow only
when manual input or `RUN_MAESTRO_NATIVE_GATE=true` requests it. Products with
server-dependent flows must start their test services before enabling that CI
step.

Baukit itself additionally compiles a freshly generated mobile fixture for
Android, and runs the Expo SQLite and notifications conformance apps on an
Android emulator, when the adapters, template, CLI, or relevant dependencies
change. [What covers iOS](#what-covers-ios) lists the iOS side.

## What covers iOS

Baukit's own CI runs these jobs on a hosted Mac. Two run when a relevant path
changes, and the Maestro flows run only in the nightly run on `main` and in runs
started by hand (`gh workflow run ci.yml --ref <branch>`):

- `generated-mobile-ios-build` compiles a generated mobile product for each auth
  provider.
- `generated-mobile-ios-e2e` runs the generated Maestro flows of a product
  without sign-in in the Simulator. It reports and blocks no pull request: one of
  ten runs of the same commit failed. XCTest did not notice that the app had
  already ended, waited 60 seconds for it and stopped Maestro's driver.
- `expo-device-ios-build` runs the unified SQLite, Hermes vectors, and
  `expo-notifications` conformance app in the Simulator, once with the permission
  granted and once with it denied, with the pass markers of the Android run. It
  uses iOS 26.5 on the `macos-26` image. No test covers notifications on iOS 27,
  because its Simulator answers no notification call for minutes after its first
  boot. See the [app's README](../../examples/expo-device-conformance/README.md).

The compile and conformance jobs each have a gate job that fails unless
the run succeeded. All of them exist only in `.github/workflows/ci.yml`. The
local gate has no iOS step, so a green `scripts/ci-gate.sh` says nothing about
iOS.

A Mac is needed for everything else. `make qa-ios` and `make e2e-ios` in a
product, and `examples/expo-device-conformance/scripts/run-ios.sh` in Baukit, stop
with an error on Linux. A Linux run never counts as an iOS pass.

No Baukit job tests sign-in or API flows on iOS. Hosted Macs cannot run the
containers of the API, PostgreSQL and Keycloak, so `make e2e-ios` on a Mac with
Docker is the check for those. Physical devices are not covered either.

## Skipped is not green

A path-excluded job is explicitly **not applicable**; it makes no native claim.
Once relevant paths select a native gate, a missing runner, SDK, credentials,
billing, emulator, or test journey is a failed or blocked result. Required
native jobs must not use `continue-on-error`, conditionally replace work with a
successful no-op, or report a Linux source check as an Android/iOS pass.

Baukit CI uses a final gate job to distinguish “not applicable” from an
attempted build that was skipped, cancelled, blocked, or failed. Products
should protect the Android workflow check on branches where mobile changes are
merged.

## Cost and runner requirements

The Android compile requires Linux, Temurin 25.0.4.1+1, the Android API 36 SDK, and Gradle;
it does not require an emulator. The real SQLite proof additionally requires
hardware virtualization and an API 36 x86_64 emulator image. Locally,
`scripts/android-sdk-setup.sh` installs only those components under
`$HOME/Android/Sdk`; `make native-android-gate` compiles a clean generated
fixture and `make expo-device-conformance` boots the emulator.

Gradle downloads the NDK that React Native pins in
`node_modules/react-native/gradle/libs.versions.toml`, 27.1.12297006 for React
Native 0.86.3. The hosted runner image does not ship that version. Baukit CI
reads it with `scripts/ci-android-ndk.sh`, restores it from the Actions cache,
and installs it with `sdkmanager` on a cache miss. A clean generated fixture
build takes about 10.5 GB for the project tree plus about 4.5 GB of Gradle user home
on a cold cache, so `scripts/ci-free-disk.sh` first removes .NET, Swift,
Haskell, Boost, PowerShell, Julia, CodeQL, and the cached Docker images from the
runner. Both scripts refuse to run outside GitHub Actions.

Baukit's Android builds run Gradle with `--warning-mode all`.
`scripts/check-gradle-deprecations.py` then fails the build when a Gradle
deprecation comes from a file Baukit owns. It counts lines of the generated
`android/` project that match the Expo template as Expo's, and anything under
`node_modules/` or inside AGP and the Kotlin Gradle plugin as third-party. Those
third-party deprecations still block `--warning-mode fail`.

`mobile/scripts/qa/build-android.sh` keeps Gradle's local build cache inside the
checkout. A remote build cache is off until an init script in
`$GRADLE_USER_HOME/init.d` configures one with `settings.buildCache.remote`. Once
it does, `build-cache.init.gradle` turns caching off for the manifest merge, the
resource tasks and the native symbol extraction, because their outputs hold
absolute paths of the checkout that stored them. All other tasks use both caches.

For the debug variant the same script writes the JavaScript bundle itself and then runs
`mobile/scripts/check-js-bundle.mjs` on it. The check fails on an async arrow function with a default,
destructured or rest parameter, because [Hermes compiles it
wrongly](https://github.com/facebook/hermes/issues/1761): its first `await` gives `undefined` without waiting, and
without an `await` it returns `undefined`. Babel rewrites such functions, but Terser makes new ones, so the bundle
is built with `--minify false`. The check does not cover the release variant, where the Gradle plugin of React Native
writes the bundle, passes the same flag and leaves only bytecode.

`make apk-bundle-gate`, the gate step `apk-bundle`, checks that the release APK holds the packages of its own build. It
builds the APK of a generated app twice, changes a file in `node_modules` before each build and looks for the change in
`assets/index.android.bundle`. The step belongs to the release tier, because the first build compiles the native code.
A change to `build-android.sh` or `build-dependencies.sh` of the mobile template also selects it. Hosted CI has no job
for it.

iOS requires macOS, Xcode 27.2, CocoaPods as selected by Expo, and available
Simulator runtime capacity. The QA and conformance scripts also need bash 5,
because macOS ships 3.2; `make qa-ios-setup` names each missing tool. The
scheduled iOS job runs on the hosted image `xcode-27`, and installs Maestro
with `mobile/scripts/qa/install-maestro.sh`, the only place that pins it. It is deliberately scheduled/manual because its
runner is slower and more expensive. A developer on Linux or WSL2 must record
iOS as **blocked locally: requires macOS/Xcode**, never passed or skipped-green.

## Generated local QA targets

Every generated mobile product has local release-build targets in
`mobile/Makefile`. Combined backend and mobile products also expose them from
the repository root:

| Target                                      | Result                                                                                                                     |
| ------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------- |
| `qa-android`                                | Starts isolated services and a dedicated Android AVD, builds and installs the release APK, then leaves it open             |
| `qa-ios`                                    | On macOS, starts isolated services and a dedicated iOS Simulator, builds and installs the release app, then leaves it open |
| `e2e-android-live`, `e2e-ios-live`          | Runs `mobile/.maestro/` against the open device                                                                            |
| `e2e-android`, `e2e-ios`                    | Starts the environment, runs Maestro, and cleans up                                                                        |
| `qa-android-down`, `qa-ios-down`, `qa-down` | Stops devices started by the targets and removes disposable service volumes                                                |

Mobile-only products run the same commands with `make -C mobile`. The Android
compatibility aliases are `qa-setup`, `e2e-mobile`, and `e2e-mobile-live`.
Android QA uses a stock `pixel_6` AVD without editing `config.ini` by default.
Set `BAUKIT_QA_AVD_CONFIG` to whitespace-separated `key=value` overrides, such
as `hw.ramSize=4096 hw.cpu.ncore=4`, when the host needs custom settings.
`BAUKIT_QA_SKIP_BUILD=1` reuses the last platform build during an exploratory
session. Do not use it after JavaScript, native dependency, or app configuration
changes.

The Android targets run on Google's emulator. `mobile/scripts/qa/android.sh` picks
the engine from the first of these that is set:

1. `make e2e-android ANDROID_ENGINE=google`
2. the environment variable `BAUKIT_QA_ANDROID_ENGINE`
3. `android_engine` under `[quality]` in `baukit.toml`, or in
   `scripts/ci-gate.toml` for the targets of the baukit repository
4. `google`

An unknown name stops the run before it starts a service or a device. A run that
fails never starts again on the other engine. `qa-android-down` and `qa-down` ignore the
choice and stop what any engine left running.

`apksim` runs the app in a container. It needs Linux and Docker, and neither KVM
nor the Android SDK. The container has a network interface that leads nowhere, because
`apksim` shows the app the interfaces of its container and a phone without one is
offline. A second container passes
connections to the ports of the API, of Keycloak and of `qa_reverse_ports` on the
host's loopback address, and to nothing else. The device gets 4 CPUs and 6 GiB,
the relay 1 CPU and 128 MiB, and `BAUKIT_QA_APKSIM_CGROUP_PARENT` puts both in a
cgroup. In the gate, `android-boot` and `android-e2e` then take neither the
emulator host lock nor an `emulator-browser` slot, unless a flow has the tag
`google-only`.

Maestro runs in the same container, from an image that you build once per host:

```sh
bash mobile/scripts/qa/android-apksim-image.sh build
```

`apksim.Dockerfile` holds the versions and SHA-256 sums of what goes into it. The tag is
a hash of them, so after a change of a pin `boot` fails and prints the build command.
To use the image on another host, pipe `docker save` with the name that
`android-apksim-image.sh name` prints into `docker load` there.

A flow on `apksim` can use only files below `mobile/.maestro`. It cannot use a second
app, a WebView, Play Services or an Android version other than the one of `apksim`. The
template marks such flows with the tag `google-only` and the reason, in a comment on the
line of the tag. `test_android.py` fails when a reason is missing. With sign-in, the
other flows open the app with a session token. When Keycloak gives none, they use the
sign-in page and fail on `apksim`.

One `make e2e-android ANDROID_ENGINE=apksim` runs both kinds. `run-maestro.sh` gives the
tagged flows to `run-maestro-split.sh`, which boots one emulator of Google for them, and
runs the others on `apksim`. So a tagged flow needs KVM, the Android SDK and Maestro on
the host. Both engines run side by side when `android.sh capacity` finds spare load and
memory. Otherwise Google's emulator starts after the last flow on `apksim`. A failure on
one engine does not stop the other. The command fails when either did, and ends with
one line per flow:

```text
qa: summary of both Android engines
qa: .maestro/screens.yaml on apksim: passed
qa: .maestro/smoke.yaml on google: failed with exit 1
```

`mobile/maestro-debug/maestro-summary.txt` holds the same lines, and
`mobile/maestro-debug/split/<engine>` the output of each engine. The emulator stays up
until `make qa-android-down`. An untagged flow never moves to `google`, also when it
fails or the image of `apksim` is missing. On `google` every flow runs there.

The device on `google` counts as the second one, so its flows read
`BAUKIT_QA_SHARD_INDEX=1`, `qa_maestro_env` gets 1, and both engines can use users of
their own. `qa_maestro_flows` still gets 0. `qa_maestro_shards` names flows per device
and cannot run beside `apksim` when one of them has the tag.

`apksim` 0.110.0 breaks characters above U+FFFF, such as emoji, in text that passes
between the app and an Expo module, in both directions. `expo-sqlite`, `expo-crypto` and
`expo-file-system` all show it. Expo calls the JNI function `NewStringUTF` with UTF-8.
Android accepts that for these characters, the Java VM of `apksim` does not. Give a flow
that needs such text the tag `google-only`, so that it runs on `google`.

Both containers carry the label `dev.baukit.qa.apksim` with a key of the state
folder. `start`, `boot` and `stop` remove what has that label, so they also find
the containers of a run that was killed. Without a next call the containers end
after 6 hours.

Each run prints the engine with its version and writes the line to
`mobile/maestro-debug/android-engine.txt`, one line per engine. Inside the gate it also goes to the
report folder of the step. `expo-device-conformance` runs on `google` only.

`scripts/android-engine-entry-test.sh google|apksim` says for each thing the mobile
tests need whether an engine can do it. The README of
`examples/expo-device-conformance` lists its checks.

The release builds embed their JavaScript and do not need Metro. A QA-only Expo
config plugin permits local HTTP in the Android release manifest and iOS
transport settings because the isolated API and Keycloak use localhost.
Production builds do not load that plugin. The compose override uses its own
project name, ports, and volumes so cleanup cannot remove normal development
data.

The generated Maestro flow covers startup, local OIDC sign-in when selected,
the main screen, and a persisted preference. It is a baseline, not a claim that
the product's workflows are covered. Add product journeys under
`mobile/.maestro/` and keep manual checks for keyboard behavior, safe areas,
orientation, permissions, deep links, and accessibility services.

`mobile/.maestro/screens.yaml` opens every static screen through its deep link.
`pnpm run screens` generates it from the route types, and `pnpm run typecheck`
fails when it is out of date. A screen that throws or redirects fails its step.
A blank screen passes, because the step only checks which route is open and that
the error screen is not shown.

An Android run also fails when the app crashed or logged a `ReactNativeJS` error,
even if every flow passed. `run-maestro.sh` reads the device log for that and
ignores other processes.

## Smoke and release evidence

Native compile proves linkage, not behavior. Product smoke coverage should
open at least one custom-scheme deep link from a terminated app and verify the
expected valid, invalid, and unauthenticated route outcomes. With the keyboard
open, verify focused controls remain visible, dismissal does not lose input,
and content/overlays respect top and bottom safe-area insets in portrait and
landscape where supported.

Route names, extra OAuth callbacks, screen wrappers, test accounts, backend
topology, and product journeys stay product-owned. Before release, combine
automated results with the physical VoiceOver/TalkBack protocol in the
[accessibility contract](./accessibility-contract.md).
