import { isTerminalRefreshError } from './oidc-support.js';

const DEFAULT_LEAD_MS = 30_000;
const DEFAULT_BASE_DELAY_MS = 1_000;
const DEFAULT_MAX_DELAY_MS = 60_000;
const EXPONENT_BASE = 2;
const MIN_RENEWAL_INTERVAL_MS = 10_000;
const MAX_TIMER_MS = 2 ** 31 - 1;

export interface TokenRenewalOptions {
  /** When the current access token expires, in epoch milliseconds of the device clock. */
  readonly expiresAt: number;
  /**
   * When the device received the token, in epoch milliseconds of the device clock. Pass the
   * `issuedAt` of the session. Without it the token counts as received now.
   */
  readonly issuedAt?: number;
  /** Refreshes the session, for example `() => client.accessToken({ forceRefresh: true })`. */
  readonly renew: () => Promise<unknown>;
  /** Called with every failed attempt, before the next one is scheduled. */
  readonly onError?: (cause: unknown) => void;
  /**
   * How long before `expiresAt` the first attempt runs. Defaults to 30 s, and is never more than half
   * of the token's lifetime.
   */
  readonly leadMs?: number;
  /** Ceiling of the first retry delay, doubled per retry. Defaults to 1 s. */
  readonly baseDelayMs?: number;
  /** Largest retry delay ceiling. Defaults to 60 s. */
  readonly maxDelayMs?: number;
  readonly now?: () => number;
  /** Random source in `[0, 1)` for full jitter. Defaults to `Math.random`. */
  readonly random?: () => number;
}

/**
 * Renews once shortly before expiry, and at the earliest 10 s after the device received the token, so a
 * wrong clock or a very short lifetime cannot renew in a loop. A clock that changes later does not
 * move the attempt. A failure retries with full-jitter exponential backoff until a
 * renewal succeeds, the provider rejects the refresh token (`invalid_grant`), or the returned cancel runs.
 */
export function scheduleTokenRenewal(options: TokenRenewalOptions): () => void {
  const now = options.now ?? Date.now;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let cancelled = false;

  const wait = (delayMs: number, then: () => void): void => {
    timer = setTimeout(
      () => {
        if (delayMs > MAX_TIMER_MS) wait(delayMs - MAX_TIMER_MS, then);
        else then();
      },
      Math.min(delayMs, MAX_TIMER_MS),
    );
  };

  const attempt = (retryIndex: number): void => {
    timer = undefined;
    void options.renew().then(
      () => undefined,
      (cause: unknown) => {
        if (cancelled) return;
        options.onError?.(cause);
        if (isTerminalRefreshError(cause)) return;
        wait(retryDelayMs(retryIndex, options), () => {
          attempt(retryIndex + 1);
        });
      },
    );
  };

  wait(firstDelayMs(options, now()), () => {
    attempt(0);
  });

  return () => {
    cancelled = true;
    if (timer !== undefined) clearTimeout(timer);
  };
}

function firstDelayMs(options: TokenRenewalOptions, now: number): number {
  const issuedAt = options.issuedAt ?? now;
  const lifetime = options.expiresAt - issuedAt;
  const age = Math.max(now - issuedAt, 0);
  const lead = Math.min(options.leadMs ?? DEFAULT_LEAD_MS, lifetime / 2);
  return Math.max(lifetime - lead - age, MIN_RENEWAL_INTERVAL_MS - age, 0);
}

function retryDelayMs(retryIndex: number, options: TokenRenewalOptions): number {
  const base = options.baseDelayMs ?? DEFAULT_BASE_DELAY_MS;
  const ceiling = Math.min(
    options.maxDelayMs ?? DEFAULT_MAX_DELAY_MS,
    base * EXPONENT_BASE ** retryIndex,
  );
  const sample = Math.min(Math.max((options.random ?? Math.random)(), 0), 1);
  return Math.floor(ceiling * sample);
}
