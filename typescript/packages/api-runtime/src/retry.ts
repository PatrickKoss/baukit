import { fullJitterBackoffMs } from './backoff.js';
import { NetworkError } from './errors.js';
import { IDEMPOTENCY_KEY_HEADER } from './headers.js';
import type { RetryableMethod, RetryOptions } from './index.js';
import { createUuid } from './request.js';

export interface NormalizedRetryOptions {
  readonly maxRetries: number;
  readonly baseDelayMs: number;
  readonly maxDelayMs: number;
  readonly maxRetryAfterMs: number;
  readonly methods: ReadonlySet<RetryableMethod>;
  readonly random: () => number;
  readonly sleep: (delayMs: number, signal: AbortSignal | null) => Promise<void>;
}

const KEYED_RETRY_ONLY = new Set(['POST', 'PATCH']);
const RETRYABLE_METHODS = new Set<string>([
  'GET',
  'HEAD',
  'OPTIONS',
  'PUT',
  'DELETE',
  'POST',
  'PATCH',
]);
const RETRYABLE_STATUSES = new Set([502, 503, 504]);
const RETRY_AFTER_STATUSES = new Set([429, 503]);
const MS_PER_SECOND = 1_000;
const DELAY_SECONDS = /^\d+$/u;

const DEFAULT_MAX_RETRIES = 2;
const DEFAULT_BASE_DELAY_MS = 100;
const DEFAULT_MAX_DELAY_MS = 2_000;
const DEFAULT_MAX_RETRY_AFTER_MS = 30_000;
const DISABLED_RETRY: RetryOptions = { maxRetries: 0, methods: [] };

export function normalizeRetryOptions(
  options: RetryOptions | false | undefined,
): NormalizedRetryOptions {
  const configured = options === false ? DISABLED_RETRY : (options ?? {});
  const maxRetries = configured.maxRetries ?? DEFAULT_MAX_RETRIES;
  const baseDelayMs = configured.baseDelayMs ?? DEFAULT_BASE_DELAY_MS;
  const maxDelayMs = configured.maxDelayMs ?? DEFAULT_MAX_DELAY_MS;
  assertFiniteNonNegativeInteger(maxRetries, 'maxRetries');
  assertFiniteNonNegative(baseDelayMs, 'baseDelayMs');
  assertFiniteNonNegative(maxDelayMs, 'maxDelayMs');
  const maxRetryAfterMs = configured.maxRetryAfterMs ?? DEFAULT_MAX_RETRY_AFTER_MS;
  assertFiniteNonNegative(maxRetryAfterMs, 'maxRetryAfterMs');
  const requestedMethods = configured.methods ?? ['GET', 'HEAD'];
  const methods = new Set(
    requestedMethods.filter((method): method is RetryableMethod => RETRYABLE_METHODS.has(method)),
  );
  return {
    maxRetries,
    baseDelayMs,
    maxDelayMs,
    maxRetryAfterMs,
    methods,
    random: configured.random ?? Math.random,
    sleep: configured.sleep ?? abortableSleep,
  };
}

function assertFiniteNonNegative(value: number, name: string): void {
  if (!Number.isFinite(value) || value < 0) {
    throw new Error(`${name} must be a finite non-negative number`);
  }
}

function assertFiniteNonNegativeInteger(value: number, name: string): void {
  assertFiniteNonNegative(value, name);
  if (!Number.isInteger(value)) {
    throw new Error(`${name} must be an integer`);
  }
}

export function shouldRetryMethod(request: Request, retry: NormalizedRetryOptions): boolean {
  const method = request.method;
  if (!retry.methods.has(method as RetryableMethod)) {
    return false;
  }
  return !KEYED_RETRY_ONLY.has(method) || request.headers.has(IDEMPOTENCY_KEY_HEADER);
}

/**
 * Returns the whole `Retry-After` delay of a `429` or `503`, or null when the response has none.
 *
 * Accepts delay-seconds and HTTP dates; a date in the past yields 0.
 */
export function retryAfterDelayMs(response: Response, now: number): number | null {
  if (!RETRY_AFTER_STATUSES.has(response.status)) {
    return null;
  }
  return parseRetryAfterMs(response.headers.get('retry-after'), now);
}

function parseRetryAfterMs(value: string | null, now: number): number | null {
  const trimmed = value?.trim() ?? '';
  if (DELAY_SECONDS.test(trimmed)) {
    return Number(trimmed) * MS_PER_SECOND;
  }
  const date = Date.parse(trimmed);
  return Number.isNaN(date) ? null : Math.max(0, date - now);
}

/**
 * Retries a `Retry-After` response, or a 502/503/504 without one, for retryable requests. A
 * `Retry-After` above `maxRetryAfterMs` is never retried: the request would wait too long, and asking
 * sooner ignores the server.
 */
export function shouldRetryResponse(
  request: Request,
  response: { readonly status: number; readonly retryAfterMs: number | null },
  retries: number,
  retry: NormalizedRetryOptions,
): boolean {
  return (
    retries < retry.maxRetries &&
    shouldRetryMethod(request, retry) &&
    (response.retryAfterMs === null
      ? RETRYABLE_STATUSES.has(response.status)
      : response.retryAfterMs <= retry.maxRetryAfterMs)
  );
}

/** The next backoff delay: the server's `Retry-After` when present, else full jitter. */
export function nextRetryDelayMs(
  retryIndex: number,
  retry: NormalizedRetryOptions,
  retryAfterMs: number | null,
): number {
  return retryAfterMs ?? fullJitterBackoffMs(retryIndex, retry);
}

export async function retryDelay(
  delayMs: number,
  sleep: NormalizedRetryOptions['sleep'],
  signal: AbortSignal | undefined,
  requestId?: string,
): Promise<void> {
  try {
    await sleep(delayMs, signal ?? null);
  } catch (cause) {
    throw abortedError(cause, requestId);
  }
  throwIfAborted(signal, requestId);
}

export function abortableSleep(delayMs: number, signal: AbortSignal | null): Promise<void> {
  if (signal === null) {
    return new Promise((resolve) => {
      globalThis.setTimeout(resolve, delayMs);
    });
  }
  if (signal.aborted) {
    return Promise.reject(abortReason(signal));
  }
  return new Promise((resolve, reject) => {
    const onAbort = (): void => {
      globalThis.clearTimeout(timer);
      reject(abortReason(signal));
    };
    const timer = globalThis.setTimeout(() => {
      signal.removeEventListener('abort', onAbort);
      resolve();
    }, delayMs);
    signal.addEventListener('abort', onAbort, { once: true });
  });
}

function abortReason(signal: AbortSignal): Error {
  return signal.reason instanceof Error
    ? signal.reason
    : new Error('API request was aborted', { cause: signal.reason });
}

function abortedError(cause: unknown, requestId = createUuid()): NetworkError {
  return new NetworkError('API request was aborted', requestId, cause, true);
}

/**
 * Throws a `NetworkError` with `aborted` once the signal aborted. Use it instead of
 * `signal.throwIfAborted()`, which React Native lacks. The signal of React Native has no `reason`
 * either, so the error has no `cause` there.
 */
export function throwIfAborted(signal: AbortSignal | undefined, requestId?: string): void {
  if (signal?.aborted === true) throw abortedError(signal.reason, requestId);
}

export function isAbortError(value: unknown): boolean {
  return value instanceof Error && value.name === 'AbortError';
}
