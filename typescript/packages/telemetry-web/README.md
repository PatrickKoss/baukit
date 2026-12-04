# `@baukit/telemetry-web`

Client error reports for web apps. The package catches `error` and `unhandledrejection` events and
render errors in a root React error boundary. It posts each one as an OTLP/HTTP JSON log record to
the relay route that `baukit-http` serves at `/telemetry/v1/logs`. The relay writes one
`client error` log line per report, so the report lands in Loki with its `trace_id`.

```sh
pnpm add @baukit/telemetry-web @baukit/api-runtime
```

```tsx
import { createApiRuntime } from '@baukit/api-runtime';
import {
  AppErrorBoundary,
  createTelemetryClient,
  installWebErrorHandlers,
} from '@baukit/telemetry-web';

const copy = {
  title: 'Something went wrong',
  detail: 'The error was reported. Reload the page to continue.',
  reload: 'Reload',
};
const telemetry = createTelemetryClient({
  endpoint: `${apiBaseUrl}/telemetry/v1/logs`,
  appVersion: '1.4.0',
  routeTemplate: () => currentRouteTemplate(),
});
installWebErrorHandlers(telemetry);

const api = createApiRuntime({
  baseUrl: apiBaseUrl,
  environment: 'production',
  traceparentProvider: telemetry.traceparentProvider,
});

root.render(
  <AppErrorBoundary telemetry={telemetry} copy={copy}>
    <App />
  </AppErrorBoundary>,
);
```

`TelemetryErrorBoundary` takes your own `fallback` instead.

## Tests that log errors

Call this once in the Vitest setup file. A test that logs an error or a warning then fails, unless
it replaced the console method with a spy:

```ts
import { failOnUnexpectedConsole } from '@baukit/telemetry-web/testing';
import { afterAll, afterEach } from 'vitest';

failOnUnexpectedConsole({ afterEach, afterAll });
```

## What a report carries

The client starts at the `error` level. A report then holds only these attributes, and the relay
drops any other key it receives:

| Attribute                  | Source                                                                                      |
| -------------------------- | ------------------------------------------------------------------------------------------- |
| `exception.type`           | the error's `name`, or the JavaScript type of a thrown non-error                            |
| `component.name`           | the boundary's `component` prop (`root` by default)                                         |
| `http.route`               | your `routeTemplate()` callback. Return a template like `/items/:id`, never a concrete path |
| `app.version`, `app.build` | the options you pass                                                                        |
| `request_id`               | the `requestId` of an `@baukit/api-runtime` error, taken from the failed response           |

The record's `traceId` is the trace id the failed API call sent in `traceparent`. An error without
a request gets a fresh trace id.

`startDebugSession(durationMs)` raises the level to `debug` until the time runs out. Call it only
for a support session the user starts. At `debug`, `buildDebugAttributes` adds the error message,
the stack with query strings and fragments removed, and the last ten route templates passed to
`recordNavigation`. The relay drops these too unless the server sets
`ClientTelemetryOptions::accept_debug`.

## What it never does

- It writes nothing to `localStorage`, `sessionStorage`, IndexedDB or caches. Route history, the
  debug session and the request to trace id map live in memory and are gone on reload.
- It never sends email addresses, tokens, cookies, user agents, device identifiers or text the
  user typed. Error messages can contain any of these, so they stay in the `debug` row.
- It does not retry. A failed post is dropped, and at most ten reports go out per minute
  (`maxReportsPerMinute`).

`@baukit/telemetry-web/core` exports everything except `installWebErrorHandlers` and has no DOM
dependency. `@baukit/telemetry-native` builds on it.
