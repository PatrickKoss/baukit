# `@baukit/telemetry-native`

Client error reports for React Native and Expo apps. It re-exports the client, the
`TelemetryErrorBoundary` and `buildDebugAttributes` from `@baukit/telemetry-web/core`, and adds
`installNativeErrorHandlers`, which reports errors and rejected promises that nobody caught, on phones and
in the web build of an Expo app.

```sh
pnpm add @baukit/telemetry-native @baukit/api-runtime
```

```tsx
import { createTelemetryClient, installNativeErrorHandlers } from '@baukit/telemetry-native';

const telemetry = createTelemetryClient({
  endpoint: `${apiBaseUrl}/telemetry/v1/logs`,
  appVersion: Constants.expoConfig?.version ?? '0.0.0',
});
installNativeErrorHandlers(telemetry);
```

The handler reports the error, then calls the handler that was installed before, so the red box in
development and the crash in production behave as they did. That handler ends the app after a fatal
error in a release build, so there it waits until the report was sent, for two seconds at most. The
report is not stored: without a connection, or with an answer that takes longer, it can be lost. Pass
`telemetry.traceparentProvider` to `createApiRuntime` so a failed call is reported under the trace
id it sent.

Render `AppErrorBoundary` at the root of the app. It takes `telemetry`, the `copy` (`title`, `detail`
and `retry`) and the `colors` of the screen it shows after a render error.

`failOnUnexpectedConsole` from `@baukit/telemetry-native/testing` fails a Jest test that logs an
error or a warning. Call it with `{ afterEach, afterAll }` in a `setupFilesAfterEnv` file. It
accepts React's `act` warning about `VirtualizedList`, which React Native updates from its own timer.
Pass patterns for other messages that no test can prevent as the second argument.

In a release build it also reports promises that nobody caught, through the rejection tracker of
Hermes. React Native turns that tracker on only in development, to show its own warning, and that
stays as it is. Hermes waits up to two seconds before it calls a promise unhandled, so a rejection
right before the app closes can be missing. Don't enable the Hermes tracker elsewhere in the app:
it has one owner, and the last call wins.

In a web build of an Expo app the same call listens to `error` and `unhandledrejection` of the window.

Hermes has no `crypto.getRandomValues` without a polyfill. The client then makes trace ids with
`Math.random`. Trace ids are correlation ids, not secrets, so that is safe. Pass `randomBytes` to
use `expo-crypto` instead.

The attribute allowlist, the `debug` level and the storage rules are the same as in
[`@baukit/telemetry-web`](../telemetry-web/README.md#what-a-report-carries).
