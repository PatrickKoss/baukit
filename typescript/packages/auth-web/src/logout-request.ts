const LOGOUT_ATTEMPTS = 3;
/** Each attempt is aborted after this long, so a hanging backend cannot hold the session lock. */
const ATTEMPT_TIMEOUT_MS = 10_000;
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

/**
 * Repeats a logout that the server was too busy for and waits as long as `Retry-After` says.
 * Returns the last answer. A network error rejects at once, and a longer `Retry-After` than a
 * person waits for is not followed.
 */
export async function sendLogout(options: {
  readonly send: (signal: AbortSignal) => Promise<Response>;
  readonly now: () => number;
  /** Read before each retry. `false` stops, because the cookie can belong to another account by then. */
  readonly sameAccount: () => boolean;
}): Promise<Response> {
  for (let remaining = LOGOUT_ATTEMPTS - 1; ; remaining -= 1) {
    const response = await attempt(options.send);
    const delay = retryDelayMs(response, options.now());
    const retry = remaining > 0 && isRetryableStatus(response.status);
    if (!retry || delay > MAX_RETRY_DELAY_MS) return response;
    await new Promise((resolve) => setTimeout(resolve, delay));
    if (!options.sameAccount()) return response;
  }
}
