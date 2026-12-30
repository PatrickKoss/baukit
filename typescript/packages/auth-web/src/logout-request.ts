import { ignoreFailure } from '@baukit/async';

import { OidcError } from '@baukit/api-runtime/oidc-error';
import type { BrowserSessionEnvironment } from './browser-session-support.js';
import type { SessionBackend } from './session-backend.js';
import { withAbort, type SessionTurns, type Turn } from './session-turns.js';

const LOGOUT_ATTEMPTS = 3;
/**
 * The backend can wait 5 seconds for its lock and then 10 for the identity provider, after it already
 * deleted the session. A shorter limit reports a failure for a session that has ended.
 */
const ATTEMPT_TIMEOUT_MS = 20_000;
/** The wait for the turn and all attempts together. No attempt starts that could not run in full. */
export const LOGOUT_TIMEOUT_MS = 45_000;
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

export interface LogoutTransport {
  readonly send: (signal: AbortSignal) => Promise<Response>;
  readonly now: () => number;
  /** Runs `work` while no other tab uses the session, unless that takes longer than the limit. */
  readonly takeWithin: <T>(milliseconds: number, work: () => Promise<T>) => Promise<Turn<T>>;
}

export function logoutTransport(
  backend: SessionBackend,
  environment: Pick<BrowserSessionEnvironment, 'now'>,
  turns: SessionTurns,
): LogoutTransport {
  return {
    send: (signal) => backend.logout(signal),
    now: () => environment.now(),
    takeWithin: (milliseconds, work) => turns.takeWithin(milliseconds, work),
  };
}

export interface LogoutRequest extends LogoutTransport {
  /** Whether the browser holds another session than the one that signs out. */
  readonly replaced: () => boolean;
  /** Whether the backend ended this session for another tab since the request began. */
  readonly endedElsewhere: () => boolean;
  /** Signs every tab out. Runs before another tab gets its turn. */
  readonly end: () => void;
}

export type LogoutAnswer =
  | { readonly status: 'ended'; readonly response: Response | undefined }
  /** Somebody signed in meanwhile and stays signed in. */
  | { readonly status: 'replaced' };

/**
 * The time since the start, by the clock that ran further. The monotonic one can stand still while the
 * device sleeps, and the other one can be set back.
 */
function stopwatch(now: () => number): () => number {
  const monotonicStart = performance.now();
  const wallStart = now();
  return () => Math.max(performance.now() - monotonicStart, now() - wallStart);
}

/** Returns the last answer, or `undefined` when there was none. */
async function sendWithRetries(
  request: LogoutRequest,
  elapsed: () => number,
): Promise<Response | undefined> {
  const fits = (delay: number): boolean =>
    elapsed() + delay + ATTEMPT_TIMEOUT_MS <= LOGOUT_TIMEOUT_MS;
  let response: Response | undefined;
  for (let remaining = LOGOUT_ATTEMPTS; remaining > 0; remaining -= 1) {
    if (request.replaced() || !fits(0)) return response;
    response = await withAbort(ATTEMPT_TIMEOUT_MS, request.send);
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
  const elapsed = stopwatch(request.now);
  const turn = await request.takeWithin(LOGOUT_TIMEOUT_MS, async () => {
    const response = await ignoreFailure(
      sendWithRetries(request, elapsed),
      'no answer is a failed logout, which the conclusion reports',
    );
    return conclude(request, response);
  });
  return turn.granted ? turn.value : conclude(request, undefined);
}

/**
 * Asks the backend to delete the cookie of an erased account. The account is gone either way, so this
 * never rejects. A new sign-in brings its own cookie, which has to stay.
 */
export async function removeErasedCookie(
  transport: LogoutTransport,
  hasNewSignIn: () => boolean,
): Promise<void> {
  await ignoreFailure(
    requestLogout({
      ...transport,
      replaced: hasNewSignIn,
      endedElsewhere: () => false,
      end: () => undefined,
    }),
    'the erased account has no session that the cookie could open',
  );
}
