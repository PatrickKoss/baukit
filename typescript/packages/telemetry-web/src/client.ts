import {
  buildDebugAttributes,
  buildDefaultAttributes,
  errorType,
  failedRequestId,
  type TelemetryAttribute,
} from './attributes.js';
import {
  defaultRandomBytes,
  newTraceIds,
  RequestTraces,
  traceparent,
  type RandomBytes,
  type TraceIds,
} from './trace.js';

/** `error` sends only the allowlisted default attributes. `debug` adds the debug row. */
export type TelemetryLevel = 'error' | 'debug';

/** The fetch shape the client posts reports with. */
export type TelemetryFetch = (input: string, init: RequestInit) => Promise<Response>;

/** Where an error was caught. */
export interface ErrorContext {
  /** The component that caught the error, for example the error boundary's name. */
  readonly componentName?: string;
}

export interface TelemetryOptions {
  /** Absolute URL of the API relay, usually `${apiBaseUrl}/telemetry/v1/logs`. */
  readonly endpoint: string;
  readonly appVersion: string;
  readonly appBuild?: string;
  /** The current route template, such as `/items/:id`. Never a concrete path. */
  readonly routeTemplate?: () => string | undefined;
  readonly fetch?: TelemetryFetch;
  readonly now?: () => number;
  readonly randomBytes?: RandomBytes;
  /** Reports sent per rolling minute; the rest are dropped. Defaults to 10. */
  readonly maxReportsPerMinute?: number;
}

/** What `@baukit/api-runtime` passes to a `traceparentProvider`. */
export interface TraceparentContext {
  readonly requestId: string;
}

export interface TelemetryClient {
  /** Pass as `traceparentProvider` to `createApiRuntime`. */
  readonly traceparentProvider: (request: Request, context?: TraceparentContext) => string;
  /** Sends one error report. Never rejects. */
  captureError(error: unknown, context?: ErrorContext): Promise<void>;
  /** Records a route template for the debug row. Kept in memory only. */
  recordNavigation(routeTemplate: string): void;
  /** Raises the level to `debug` until `durationMs` passes. Start it only for a user-started support session. */
  startDebugSession(durationMs: number): void;
  endDebugSession(): void;
  level(): TelemetryLevel;
}

const MINUTE_MS = 60_000;
const DEFAULT_MAX_REPORTS_PER_MINUTE = 10;
const MAX_ROUTE_HISTORY = 10;
const NANOS_PER_MILLI = 1_000_000n;
const SEVERITY_ERROR = 17;
const SCOPE_NAME = '@baukit/telemetry';

interface LogRecordInput {
  readonly ids: TraceIds;
  readonly attributes: TelemetryAttribute[];
  readonly timeMs: number;
}

/** Builds the OTLP/HTTP JSON logs request for one error report. */
export function otlpLogsRequest(input: LogRecordInput): unknown {
  return {
    resourceLogs: [
      {
        resource: { attributes: [] },
        scopeLogs: [
          {
            scope: { name: SCOPE_NAME },
            logRecords: [
              {
                timeUnixNano: (BigInt(Math.trunc(input.timeMs)) * NANOS_PER_MILLI).toString(),
                severityNumber: SEVERITY_ERROR,
                severityText: 'ERROR',
                body: { stringValue: 'client error' },
                traceId: input.ids.traceId,
                spanId: input.ids.spanId,
                attributes: input.attributes,
              },
            ],
          },
        ],
      },
    ],
  };
}

/** Creates a client that reports errors to the API relay. It writes nothing to device storage. */
export function createTelemetryClient(options: TelemetryOptions): TelemetryClient {
  const now = options.now ?? Date.now;
  const randomBytes = options.randomBytes ?? defaultRandomBytes;
  const send = options.fetch ?? ((input, init) => globalThis.fetch(input, init));
  const maxReports = options.maxReportsPerMinute ?? DEFAULT_MAX_REPORTS_PER_MINUTE;
  const requestTraces = new RequestTraces();
  const routeHistory: string[] = [];
  let sentAt: number[] = [];
  let debugUntil = 0;

  const level = (): TelemetryLevel => (now() < debugUntil ? 'debug' : 'error');

  const withinBudget = (): boolean => {
    const time = now();
    sentAt = sentAt.filter((sent) => time - sent < MINUTE_MS);
    if (sentAt.length >= maxReports) {
      return false;
    }
    sentAt.push(time);
    return true;
  };

  const traceIdsFor = (error: unknown): TraceIds => {
    const fresh = newTraceIds(randomBytes);
    const requestId = failedRequestId(error);
    const traceId = requestId === undefined ? undefined : requestTraces.traceId(requestId);
    return traceId === undefined ? fresh : { traceId, spanId: fresh.spanId };
  };

  return {
    traceparentProvider(_request, context) {
      const ids = newTraceIds(randomBytes);
      if (context !== undefined) {
        requestTraces.remember(context.requestId, ids.traceId);
      }
      return traceparent(ids);
    },
    async captureError(error, context = {}) {
      if (!withinBudget()) {
        return;
      }
      const attributes = buildDefaultAttributes({
        errorType: errorType(error),
        componentName: context.componentName,
        routeTemplate: options.routeTemplate?.(),
        appVersion: options.appVersion,
        appBuild: options.appBuild,
        requestId: failedRequestId(error),
      });
      if (level() === 'debug') {
        attributes.push(...buildDebugAttributes(error, routeHistory));
      }
      const body = otlpLogsRequest({ ids: traceIdsFor(error), attributes, timeMs: now() });
      try {
        await send(options.endpoint, {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify(body),
          credentials: 'omit',
          keepalive: true,
        });
      } catch {
        // A lost report must not raise a new error that would be reported again.
      }
    },
    recordNavigation(routeTemplate) {
      routeHistory.push(routeTemplate);
      routeHistory.splice(0, Math.max(0, routeHistory.length - MAX_ROUTE_HISTORY));
    },
    startDebugSession(durationMs) {
      debugUntil = now() + durationMs;
    },
    endDebugSession() {
      debugUntil = 0;
    },
    level,
  };
}
