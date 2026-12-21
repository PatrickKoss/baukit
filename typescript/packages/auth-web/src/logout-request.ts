import { OidcError } from './oidc-errors.js';

const LOGOUT_ATTEMPTS = 3;
/**
 * The backend can wait 5 seconds for its lock and then 10 for the identity provider, after it already
 * deleted the session. A shorter limit reports a failure for a session that has ended.
 */
const ATTEMPT_TIMEOUT_MS = 20_000;
/** All attempts together. No retry starts that could not run for a whole attempt. */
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
  /** Whether the browser holds the session of another account than the one that signs out. */
  readonly replaced: () => boolean;
}

/** Returns the last answer, or `undefined` when nothing was sent for an account that was replaced. */
async function sendWithRetries(request: LogoutRequest): Promise<Response | undefined> {
  const startedAt = performance.now();
  let response: Response | undefined;
  for (let remaining = LOGOUT_ATTEMPTS; remaining > 0; remaining -= 1) {
    if (request.replaced()) return response;
    response = await attempt(request.send);
    if (!isRetryableStatus(response.status) || remaining === 1) return response;
    const delay = retryDelayMs(response, request.now());
    const nextEnd = performance.now() - startedAt + delay + ATTEMPT_TIMEOUT_MS;
    if (delay > MAX_RETRY_DELAY_MS || nextEnd > TOTAL_TIMEOUT_MS) return response;
    await new Promise((resolve) => setTimeout(resolve, delay));
  }
  return response;
}

/**
 * Asks the backend to end the session and rejects with `logout_failed` unless it did. Repeats a 429 or
 * 5xx after the time in `Retry-After`. A network error, and a `Retry-After` longer than a person waits
 * for, rejects at once.
 */
export async function requestLogout(request: LogoutRequest): Promise<Response> {
  let response: Response | undefined;
  try {
    response = await sendWithRetries(request);
  } catch {
    throw new OidcError('logout_failed', { retryable: true });
  }
  if (response?.ok === true) return response;
  throw new OidcError(
    'logout_failed',
    response === undefined
      ? {}
      : { status: response.status, retryable: isRetryableStatus(response.status) },
  );
}
