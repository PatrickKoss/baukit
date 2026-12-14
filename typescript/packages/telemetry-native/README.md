# `@baukit/telemetry-native`

Client error reports for React Native and Expo apps. It re-exports the client, the
`TelemetryErrorBoundary` and `buildDebugAttributes` from `@baukit/telemetry-web/core`, and adds
`installNativeErrorHandlers`, which hooks React Native's `ErrorUtils` global handler.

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
development and the crash in production behave as they did. Pass
`telemetry.traceparentProvider` to `createApiRuntime` so a failed call is reported under the trace
id it sent.

Render `AppErrorBoundary` at the root of the app. It takes `telemetry`, the `copy` (`title`, `detail`
and `retry`) and the `colors` of the screen it shows after a render error.

`failOnUnexpectedConsole` from `@baukit/telemetry-native/testing` fails a Jest test that logs an
error or a warning. Call it with `{ afterEach, afterAll }` in a `setupFilesAfterEnv` file. It
accepts React's `act` warning about `VirtualizedList`, which React Native updates from its own timer.
Pass patterns for other messages that no test can prevent as the second argument.

Hermes does not expose unhandled promise rejections through `ErrorUtils`. Catch rejected promises
where you start them, or call `telemetry.captureError` yourself.

Hermes has no `crypto.getRandomValues` without a polyfill. The client then makes trace ids with
`Math.random`. Trace ids are correlation ids, not secrets, so that is safe. Pass `randomBytes` to
use `expo-crypto` instead.

The attribute allowlist, the `debug` level and the storage rules are the same as in
[`@baukit/telemetry-web`](../telemetry-web/README.md#what-a-report-carries).
