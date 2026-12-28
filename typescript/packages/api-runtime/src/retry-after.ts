const RETRY_AFTER_STATUSES = new Set([429, 503]);
const MS_PER_SECOND = 1_000;
const DELAY_SECONDS = /^\d+$/u;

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
