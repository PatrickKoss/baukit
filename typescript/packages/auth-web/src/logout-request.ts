import { ignoreFailure } from '@baukit/async';

import { OidcError } from './oidc-errors.js';

const LOGOUT_ATTEMPTS = 3;
/**
 * The backend can wait 5 seconds for its lock and then 10 for the identity provider, after it already
 * deleted the session. A shorter limit reports a failure for a session that has ended.
 */
const ATTEMPT_TIMEOUT_MS = 20_000;
/** The wait for the lock and all attempts together. No attempt starts that could not run in full. */
const TOTAL_TIMEOUT_MS = 45_000;
const DEFAULT_RETRY_DELAY_MS = 1000;
const MAX_RETRY_DELAY_MS = 5000;
const MS_PER_SECOND = 1000;
const HTTP_TOO_MANY_REQUESTS = 429;
const HTTP_SERVER_ERROR = 500;
const DELAY_SECONDS = /^\d+$/u;

export function isRetryableStatus(status: number): boolean {
  return status === HTTP_TOO_MANY_REQUESTS || status >= HTTP_SERVER_ERROR;
}

/** A browser hides the header of another origin unless the server exposes it. */
function retryDelayMs(response: Response, now: number): number {
  const value = response.headers.get('retry-after')?.trim() ?? '';
  if (DELAY_SECONDS.test(value)) return Number(value) * MS_PER_SECOND;
  const date = Date.parse(value);
  return Number.isNaN(date) ? DEFAULT_RETRY_DELAY_MS : Math.max(0, date - now);
}

async function attempt(send: (signal: AbortSignal) => Promise<Response>): Promise<Response> {
  const controller = new AbortController();
  const timer = setTimeout(() => {
    controller.abort();
  }, ATTEMPT_TIMEOUT_MS);
  try {
    return await send(controller.signal);
  } finally {
    clearTimeout(timer);
  }
}

export interface LogoutRequest {
  readonly send: (signal: AbortSignal) => Promise<Response>;
  readonly now: () => number;
  /** Runs `work` while no other tab uses the session. */
  readonly exclusively: <T>(work: () => Promise<T>) => Promise<T>;
  /** Whether the browser holds the session of another account than the one that signs out. */
  readonly replaced: () => boolean;
  /** Whether another tab signed this account out since the request began. */
  readonly endedElsewhere: () => boolean;
  /** Signs every tab out. Runs before another tab gets its turn. */
  readonly end: () => void;
}

export type LogoutAnswer =
  | { readonly status: 'ended'; readonly response: Response | undefined }
  /** Another account signed in meanwhile and stays signed in. */
  | { readonly status: 'replaced' };

/** Returns the last answer, or `undefined` when there was none. */
async function sendWithRetries(
  request: LogoutRequest,
  startedAt: number,
): Promise<Response | undefined> {
  const fits = (delay: number): boolean =>
    performance.now() - startedAt + delay + ATTEMPT_TIMEOUT_MS <= TOTAL_TIMEOUT_MS;
  if (!fits(0)) return undefined;
  let response: Response | undefined;
  for (let remaining = LOGOUT_ATTEMPTS; remaining > 0; remaining -= 1) {
    if (request.replaced()) return response;
    response = await attempt(request.send);
    if (!isRetryableStatus(response.status) || remaining === 1) return response;
    const delay = retryDelayMs(response, request.now());
    if (delay > MAX_RETRY_DELAY_MS || !fits(delay)) return response;
    await new Promise((resolve) => setTimeout(resolve, delay));
  }
  return response;
}

function conclude(request: LogoutRequest, response: Response | undefined): LogoutAnswer {
  if (request.replaced()) return { status: 'replaced' };
  if (response?.ok === true || request.endedElsewhere()) {
    request.end();
    return { status: 'ended', response };
  }
  throw new OidcError(
    'logout_failed',
    response === undefined
      ? { retryable: true }
      : { status: response.status, retryable: isRetryableStatus(response.status) },
  );
}

/**
 * Asks the backend to end the session and rejects with `logout_failed` unless it did. Repeats a 429 or
 * 5xx after the time in `Retry-After`. A network error, and a `Retry-After` longer than a person waits
 * for, rejects at once. Another tab that signs out began earlier, so it is done before this one gives up.
 */
export async function requestLogout(request: LogoutRequest): Promise<LogoutAnswer> {
  const startedAt = performance.now();
  let isGivenUp = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const limit = new Promise<undefined>((resolve) => {
    timer = setTimeout(() => {
      isGivenUp = true;
      resolve(undefined);
    }, TOTAL_TIMEOUT_MS);
  });
  const turn = request.exclusively(async () => {
    if (isGivenUp) return undefined;
    clearTimeout(timer);
    const response = await ignoreFailure(
      sendWithRetries(request, startedAt),
      'no answer is a failed logout, which the conclusion reports',
    );
    return conclude(request, response);
  });
  try {
    return (await Promise.race([turn, limit])) ?? conclude(request, undefined);
  } finally {
    clearTimeout(timer);
  }
}
