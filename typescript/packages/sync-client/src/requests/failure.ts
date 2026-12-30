import {
  isAccountChangedError,
  isApiError,
  isApiUnavailableError,
  isHttpError,
  isNetworkError,
  requestsSent,
  type ApiError,
  type HttpError,
} from '@baukit/api-runtime';
import {
  IDEMPOTENCY_KEY_EXPIRED_CODE,
  IDEMPOTENCY_KEY_IN_PROGRESS_CODE,
} from '@baukit/api-runtime/idempotency';

import {
  SyncAuthError,
  SyncNetworkError,
  SyncRateLimitError,
  SyncServerError,
  SyncTransportError,
} from '../error.js';
import type { Refusal } from './contracts.js';

const UNAUTHORIZED = 401;
const REQUEST_TIMEOUT = 408;
const TOO_MANY_REQUESTS = 429;
const CLIENT_ERROR_MIN = 400;
const SERVER_ERROR_MIN = 500;

export const ACCOUNT = 'The stored requests belong to another account than the session.';
const NO_ANSWER = 'The stored request got no answer.';
const NO_SESSION = 'The server did not accept the session.';

/** What a failed call says about its request and about the rest of the run. */
export interface Failure {
  /** `unclear`: the server can have done it. `expired`: the server knows the key and no longer the answer. */
  readonly answer: 'unclear' | 'expired' | Refusal;
  readonly ends: 'lane' | 'run';
  /** For the scheduler. */
  readonly error: SyncTransportError;
}

/**
 * Reads an error of `@baukit/api-runtime`. A `SyncTransportError` of the app goes to the scheduler as it is.
 * Any other error leaves the request unclear and ends its lane.
 */
export function readFailure(error: unknown): Failure {
  if (error instanceof SyncTransportError) return unclear('lane', error);
  if (isAccountChangedError(error)) return unclear('run', new SyncAuthError(ACCOUNT, error));
  if (isApiUnavailableError(error)) {
    const isNetwork = error.reason === 'network';
    return unclear(
      error.scope === 'origin' ? 'run' : 'lane',
      isNetwork ? new SyncNetworkError(NO_ANSWER, error) : waitUntil(error.retryAt, error),
    );
  }
  if (isApiError(error) || isHttpError(error)) return readAnswer(error);
  if (isNetworkError(error)) {
    return unclear(
      requestsSent(error) === 0 ? 'lane' : 'run',
      new SyncNetworkError(NO_ANSWER, error),
    );
  }
  return unclear('lane', new SyncTransportError('The stored request failed.', true, error));
}

function readAnswer(error: ApiError | HttpError): Failure {
  const { status, retryAt } = error;
  const code = isApiError(error) ? error.code : undefined;
  const refused = (retryable: boolean) =>
    new SyncServerError(`The server answered ${String(status)}.`, retryable, error);
  if (code === IDEMPOTENCY_KEY_IN_PROGRESS_CODE) return unclear('lane', refused(true));
  if (code === IDEMPOTENCY_KEY_EXPIRED_CODE) {
    return { answer: 'expired', ends: 'lane', error: refused(false) };
  }
  const later = retryAt === undefined ? refused(true) : waitUntil(retryAt, error);
  if (status === UNAUTHORIZED) return unclear('run', new SyncAuthError(NO_SESSION, error));
  if (status === REQUEST_TIMEOUT) return unclear('run', new SyncNetworkError(NO_ANSWER, error));
  if (status === TOO_MANY_REQUESTS) return unclear('run', later);
  if (status >= SERVER_ERROR_MIN || status < CLIENT_ERROR_MIN) return unclear('lane', later);
  return {
    answer: code === undefined ? { status } : { status, code },
    ends: 'lane',
    error: refused(false),
  };
}

function unclear(ends: Failure['ends'], error: SyncTransportError): Failure {
  return { answer: 'unclear', ends, error };
}

function waitUntil(retryAt: number, cause: unknown): SyncRateLimitError {
  const at = new Date(retryAt).toISOString();
  return new SyncRateLimitError('The server asked to wait.', at, null, cause);
}

/**
 * The error that brings the scheduler back first. A lane whose server asked to wait longer stays quiet then,
 * because the API runtime refuses its route until that time.
 */
export function soonest(
  current: SyncTransportError | undefined,
  next: SyncTransportError,
): SyncTransportError {
  return current === undefined || waitOf(next) < waitOf(current) ? next : current;
}

/** Epoch milliseconds of a named time, 0 for the backoff of the scheduler. */
function waitOf(error: SyncTransportError): number {
  if (!error.retryable && !(error instanceof SyncRateLimitError)) return Infinity;
  const retryAt = error instanceof SyncRateLimitError ? Date.parse(error.retryAt) : 0;
  return Number.isNaN(retryAt) ? 0 : retryAt;
}
