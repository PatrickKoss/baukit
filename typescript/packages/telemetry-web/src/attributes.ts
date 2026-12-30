import { isRecord, isString } from '@baukit/type-guards';

/** One OTLP attribute with a string value. */
export interface TelemetryAttribute {
  readonly key: string;
  readonly value: { readonly stringValue: string };
}

/** What a client may send at the default `error` level. */
export interface DefaultAttributeInput {
  readonly errorType: string;
  readonly componentName?: string | undefined;
  readonly routeTemplate?: string | undefined;
  readonly appVersion: string;
  readonly appBuild?: string | undefined;
  readonly requestId?: string | undefined;
}

const MAX_NAVIGATION_STEPS = 10;
const QUERY_OR_ADDRESS_FRAGMENT = /(?:\?|(\/[^\s()?#]*)#)\S*?(?=(?::\d+){0,2}[),]*(?:\s|$))/gm;

function attribute(key: string, value: string | undefined): TelemetryAttribute[] {
  return value === undefined || value === '' ? [] : [{ key, value: { stringValue: value } }];
}

/** Builds the allowlisted attributes of the default level. The relay keeps only these keys. */
export function buildDefaultAttributes(input: DefaultAttributeInput): TelemetryAttribute[] {
  return [
    ...attribute('exception.type', input.errorType),
    ...attribute('component.name', input.componentName),
    ...attribute('http.route', input.routeTemplate),
    ...attribute('app.version', input.appVersion),
    ...attribute('app.build', input.appBuild),
    ...attribute('request_id', input.requestId),
  ];
}

/**
 * Builds the attributes only a `debug` support session sends: the error message, the stack with
 * query strings and fragments removed, and the last route templates the user visited.
 */
export function buildDebugAttributes(
  error: unknown,
  routeHistory: readonly string[],
): TelemetryAttribute[] {
  const message = error instanceof Error ? error.message : undefined;
  const stack =
    error instanceof Error ? error.stack?.replace(QUERY_OR_ADDRESS_FRAGMENT, '$1') : undefined;
  const steps = routeHistory.slice(-MAX_NAVIGATION_STEPS).join(' > ');
  return [
    ...attribute('exception.message', message),
    ...attribute('exception.stacktrace', stack),
    ...attribute('navigation.steps', steps),
  ];
}

/** The error type reported at every level: the error's name, or the JavaScript type of a non-error. */
export function errorType(error: unknown): string {
  if (error instanceof Error) {
    return error.name;
  }
  return error === null ? 'null' : typeof error;
}

/** The `request_id` an `@baukit/api-runtime` error carries from the failed response. */
export function failedRequestId(error: unknown): string | undefined {
  if (!isRecord(error)) {
    return undefined;
  }
  const requestId = error['requestId'];
  return isString(requestId) ? requestId : undefined;
}
