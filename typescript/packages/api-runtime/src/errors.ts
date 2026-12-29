import { isRecord } from '@baukit/type-guards';

import { REQUEST_ID_HEADER } from './headers.js';
import { retryAfterDelayMs } from './retry-after.js';

/** JSON values accepted in Baukit error details. */
export type JsonValue =
  null | boolean | number | string | readonly JsonValue[] | { readonly [key: string]: JsonValue };

/** A validated Baukit error envelope. */
export interface ApiErrorEnvelope<Code extends string = string> {
  readonly error: {
    readonly code: Code;
    readonly message: string;
    readonly requestId: string;
    readonly details: Readonly<Record<string, JsonValue>>;
  };
}

/** A non-success response using Baukit's standard JSON error envelope. */
export class ApiError<Code extends string = string> extends Error {
  readonly kind = 'api' as const;
  readonly code: Code;
  readonly requestId: string;
  readonly details: Readonly<Record<string, JsonValue>>;
  readonly status: number;
  /**
   * How long the server asked to wait, counted from its answer: the whole `Retry-After` of a `429` or
   * `503`, also above `maxRetryAfterMs`. Absent when the answer had no usable header.
   */
  declare readonly retryAfterMs?: number;
  /** When that wait ends, in epoch milliseconds. Absent with `retryAfterMs`. */
  declare readonly retryAt?: number;

  constructor(
    envelope: ApiErrorEnvelope<Code>,
    status: number,
    retryAfterMs?: number,
    retryAt?: number,
  ) {
    super(envelope.error.message);
    this.name = 'ApiError';
    this.code = envelope.error.code;
    this.requestId = envelope.error.requestId;
    this.details = envelope.error.details;
    this.status = status;
    if (retryAfterMs !== undefined) this.retryAfterMs = retryAfterMs;
    if (retryAt !== undefined) this.retryAt = retryAt;
  }
}

/**
 * A transport failure where no HTTP response was available (including CORS failures), or a request whose
 * credentials could not be renewed because `onUnauthorized` or `tokenProvider` rejected.
 */
export class NetworkError extends Error {
  readonly kind = 'network' as const;
  readonly requestId: string;
  readonly aborted: boolean;

  constructor(message: string, requestId: string, cause: unknown, aborted = false) {
    super(message, { cause });
    this.name = 'NetworkError';
    this.requestId = requestId;
    this.aborted = aborted;
  }
}

/** What a cooldown holds back: every call to the origin, or only one method and path on it. */
export type UnavailableScope = 'origin' | 'route';

/** What started a cooldown: a `Retry-After` of the server, or repeated network failures. */
export type UnavailableReason = 'retry-after' | 'network';

/**
 * The origin or the route is cooling down after a `Retry-After` or repeated network failures; no
 * request was sent.
 */
export class ApiUnavailableError extends Error {
  readonly kind = 'unavailable' as const;
  readonly requestId: string;
  /** Epoch milliseconds after which the call may be sent again. */
  readonly retryAt: number;
  /** Whether other routes of the origin are held too. Show an outage only for `origin`. */
  readonly scope: UnavailableScope;
  /**
   * What holds the call until `retryAt`. With `network` the server may be fine and only the connection
   * is not, and `passNetworkHold` sends the call anyway.
   */
  readonly reason: UnavailableReason;

  constructor(
    requestId: string,
    retryAt: number,
    scope: UnavailableScope = 'origin',
    reason: UnavailableReason = 'retry-after',
  ) {
    super('API is temporarily unavailable');
    this.name = 'ApiUnavailableError';
    this.requestId = requestId;
    this.retryAt = retryAt;
    this.scope = scope;
    this.reason = reason;
  }
}

/** A non-success HTTP response that did not contain a valid Baukit error envelope. */
export class HttpError extends Error {
  readonly kind = 'http' as const;
  readonly status: number;
  readonly requestId: string | null;
  readonly body: unknown;
  /** The same wait as `ApiError.retryAfterMs`, for an answer without an envelope. */
  declare readonly retryAfterMs?: number;
  /** The same time as `ApiError.retryAt`. */
  declare readonly retryAt?: number;

  constructor(response: Response, body: unknown, retryAfterMs?: number, retryAt?: number) {
    const suffix = response.statusText === '' ? '' : ` ${response.statusText}`;
    super(`HTTP ${String(response.status)}${suffix}`);
    this.name = 'HttpError';
    this.status = response.status;
    this.requestId = response.headers.get(REQUEST_ID_HEADER);
    this.body = body;
    if (retryAfterMs !== undefined) this.retryAfterMs = retryAfterMs;
    if (retryAt !== undefined) this.retryAt = retryAt;
  }
}

/** Narrows an unknown value to an ApiError, optionally with one specific code. */
export function isApiError(value: unknown): value is ApiError;
export function isApiError<Code extends string>(
  value: unknown,
  code: Code,
): value is ApiError<Code>;
export function isApiError(value: unknown, code?: string): value is ApiError {
  return value instanceof ApiError && (code === undefined || value.code === code);
}

/** Narrows an unknown value to a NetworkError. */
export function isNetworkError(value: unknown): value is NetworkError {
  return value instanceof NetworkError;
}

/** Narrows an unknown value to an ApiUnavailableError. */
export function isApiUnavailableError(value: unknown): value is ApiUnavailableError {
  return value instanceof ApiUnavailableError;
}

/** Narrows an unknown value to an HttpError. */
export function isHttpError(value: unknown): value is HttpError {
  return value instanceof HttpError;
}

/**
 * Parses the exact Baukit error envelope shape, returning null for any other value. `retryAfterMs` is
 * the wait that the answer named, for `ApiError.retryAfterMs`, and `retryAt` its end.
 */
export function parseApiErrorEnvelope(
  value: unknown,
  status: number,
  retryAfterMs?: number,
  retryAt?: number,
): ApiError | null {
  if (!isRecord(value) || !isRecord(value['error'])) {
    return null;
  }

  const error = value['error'];
  if (
    typeof error['code'] !== 'string' ||
    typeof error['message'] !== 'string' ||
    typeof error['requestId'] !== 'string' ||
    !isJsonObject(error['details'])
  ) {
    return null;
  }

  return new ApiError(
    {
      error: {
        code: error['code'],
        message: error['message'],
        requestId: error['requestId'],
        details: error['details'],
      },
    },
    status,
    retryAfterMs,
    retryAt,
  );
}

/**
 * Converts a non-success HTTP response into an ApiError or HttpError. `now` is the time of the answer in
 * epoch milliseconds, from which a `Retry-After` date counts.
 */
export async function normalizeResponseError(
  response: Response,
  now = Date.now(),
): Promise<ApiError | HttpError> {
  const retryAfterMs = retryAfterDelayMs(response, now) ?? undefined;
  const retryAt = retryAfterMs === undefined ? undefined : now + retryAfterMs;
  let body: unknown;
  try {
    const text = await response.clone().text();
    if (text !== '') {
      try {
        body = JSON.parse(text) as unknown;
      } catch {
        body = text;
      }
    }
  } catch {
    body = undefined;
  }

  return (
    parseApiErrorEnvelope(body, response.status, retryAfterMs, retryAt) ??
    new HttpError(response, body, retryAfterMs, retryAt)
  );
}

function isJsonObject(value: unknown): value is Readonly<Record<string, JsonValue>> {
  return isRecord(value) && Object.values(value).every(isJsonValue);
}

function isJsonValue(value: unknown): value is JsonValue {
  if (
    value === null ||
    typeof value === 'string' ||
    typeof value === 'boolean' ||
    (typeof value === 'number' && Number.isFinite(value))
  ) {
    return true;
  }
  if (Array.isArray(value)) {
    return value.every(isJsonValue);
  }
  return isJsonObject(value);
}
