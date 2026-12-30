/** Per-origin cooldown options. */
export interface CooldownOptions {
  /** Consecutive network failures (timeouts included) that start a cooldown. Defaults to 5. */
  readonly networkFailureThreshold?: number;
  /** First cooldown started by the network failure threshold, in milliseconds. Defaults to 30,000. */
  readonly networkFailureCooldownMs?: number;
  /** Cap for a cooldown started by network failures, including doubled ones. Defaults to 300,000. */
  readonly maxCooldownMs?: number;
  /** Cap for the hold of a `Retry-After`, in milliseconds. Defaults to 3,600,000. */
  readonly maxRetryAfterHoldMs?: number;
  /** Share in percent taken off a network failure cooldown at random. Defaults to 20. */
  readonly jitterPercent?: number;
  /** Random source in `[0, 1]` for the jitter. Values outside are clamped. Defaults to `Math.random`. */
  readonly random?: () => number;
  /**
   * Reports whether the device is offline; failures while it returns true do not count. Defaults to
   * `navigator.onLine === false`, which never fires on React Native, so pass a check backed by the
   * platform's network state there and call {@link OriginCooldown.reconnected} when it comes back.
   */
  readonly isOffline?: () => boolean;
}

const DEFAULT_NETWORK_FAILURE_THRESHOLD = 5;
const DEFAULT_NETWORK_FAILURE_COOLDOWN_MS = 30_000;
const DEFAULT_MAX_COOLDOWN_MS = 300_000;
const DEFAULT_MAX_RETRY_AFTER_HOLD_MS = 3_600_000;
const DEFAULT_JITTER_PERCENT = 20;
const PERCENT = 100;
const EXPONENT_BASE = 2;

interface OriginState {
  consecutiveNetworkFailures: number;
  networkOpenings: number;
  retryAt: number;
  networkRetryAt: number;
}

interface OnlineStatus {
  navigator?: { onLine?: boolean };
}

const runtime = globalThis as OnlineStatus;

function navigatorOffline(): boolean {
  return runtime.navigator?.onLine === false;
}

function assertNonNegative(value: number, name: string): void {
  if (!Number.isFinite(value) || value < 0) {
    throw new Error(`${name} must be a finite non-negative number`);
  }
}

/**
 * Tracks when each origin may be called again.
 *
 * A `503` with `Retry-After` and the service-wide header, or a run of network failures, blocks the
 * origin until `retryAt`. Any other `429` or `503` with `Retry-After` blocks only the route it
 * answered. Failures while the browser is offline
 * do not count. The first `blockedUntil` or `recordNetworkFailure` that sees the browser online again
 * after it was seen offline calls {@link OriginCooldown.reconnected}. Each run of network failures
 * without a response in between doubles the cooldown up to `maxCooldownMs`, minus jitter, matching
 * the open time in `fixtures/resilience/breaker-v1.json`. A clock that was set back does not hold longer:
 * the next use after it cuts every hold to its limit from the new time.
 */
export class OriginCooldown {
  readonly #threshold: number;
  readonly #networkCooldownMs: number;
  readonly #maxCooldownMs: number;
  readonly #maxRetryAfterHoldMs: number;
  readonly #jitterRatio: number;
  readonly #random: () => number;
  readonly #now: () => number;
  readonly #isOffline: () => boolean;
  readonly #origins = new Map<string, OriginState>();
  readonly #routes = new Map<string, number>();
  #seenOffline = false;

  constructor(options: CooldownOptions, now: () => number) {
    this.#threshold = options.networkFailureThreshold ?? DEFAULT_NETWORK_FAILURE_THRESHOLD;
    this.#networkCooldownMs =
      options.networkFailureCooldownMs ?? DEFAULT_NETWORK_FAILURE_COOLDOWN_MS;
    this.#maxCooldownMs = options.maxCooldownMs ?? DEFAULT_MAX_COOLDOWN_MS;
    this.#maxRetryAfterHoldMs = options.maxRetryAfterHoldMs ?? DEFAULT_MAX_RETRY_AFTER_HOLD_MS;
    const jitterPercent = options.jitterPercent ?? DEFAULT_JITTER_PERCENT;
    if (!Number.isInteger(this.#threshold) || this.#threshold < 1) {
      throw new Error('networkFailureThreshold must be a positive integer');
    }
    assertNonNegative(this.#networkCooldownMs, 'networkFailureCooldownMs');
    assertNonNegative(this.#maxCooldownMs, 'maxCooldownMs');
    assertNonNegative(this.#maxRetryAfterHoldMs, 'maxRetryAfterHoldMs');
    if (!Number.isFinite(jitterPercent) || jitterPercent < 0 || jitterPercent > PERCENT) {
      throw new Error('jitterPercent must be between 0 and 100');
    }
    this.#jitterRatio = jitterPercent / PERCENT;
    this.#random = options.random ?? Math.random;
    this.#now = now;
    this.#isOffline = options.isOffline ?? navigatorOffline;
  }

  /** Returns the time the origin, or `route` on it, unblocks, or null when calls may proceed. */
  blockedUntil(origin: string, route?: string): number | null {
    this.#trackConnectivity();
    this.#capHolds();
    const networkRetryAt = this.#origins.get(origin)?.networkRetryAt ?? 0;
    const retryAt = Math.max(networkRetryAt, this.retryAfterUntil(origin, route) ?? 0);
    return this.#now() < retryAt ? retryAt : null;
  }

  /** Like {@link OriginCooldown.blockedUntil}, but ignores a hold from network failures. */
  retryAfterUntil(origin: string, route?: string): number | null {
    this.#capHolds();
    const routeRetryAt = route === undefined ? 0 : this.#routeRetryAt(routeKey(origin, route));
    const retryAt = Math.max(this.#origins.get(origin)?.retryAt ?? 0, routeRetryAt);
    return this.#now() < retryAt ? retryAt : null;
  }

  /**
   * Blocks the origin, or only `route` on it, for `delayMs` from now, at most
   * `maxRetryAfterHoldMs`, never shortening an existing cooldown.
   */
  coolDown(origin: string, delayMs: number, route?: string): void {
    this.#capHolds();
    const until = this.#now() + Math.min(delayMs, this.#maxRetryAfterHoldMs);
    if (route !== undefined) {
      const key = routeKey(origin, route);
      this.#routes.set(key, Math.max(this.#routeRetryAt(key), until));
      return;
    }
    const state = this.#state(origin);
    state.retryAt = Math.max(state.retryAt, until);
  }

  /**
   * Drops the network failure count and cooldown of `origin`, or of every origin without one;
   * `Retry-After` holds stay. The cooldown calls it itself once it sees the browser back online; call
   * it from your own `online` handler to react before the next request.
   */
  reconnected(origin?: string): void {
    for (const [key, state] of this.#origins) {
      if (origin !== undefined && key !== origin) continue;
      state.consecutiveNetworkFailures = 0;
      state.networkOpenings = 0;
      state.networkRetryAt = 0;
    }
  }

  recordResponse(origin: string): void {
    for (const [key, retryAt] of this.#routes) {
      if (this.#now() >= retryAt) this.#routes.delete(key);
    }
    const state = this.#origins.get(origin);
    if (state === undefined) {
      return;
    }
    state.consecutiveNetworkFailures = 0;
    state.networkOpenings = 0;
    if (this.#now() >= Math.max(state.retryAt, state.networkRetryAt)) {
      this.#origins.delete(origin);
    }
  }

  recordNetworkFailure(origin: string): void {
    if (this.#trackConnectivity()) {
      return;
    }
    this.#capHolds();
    const state = this.#state(origin);
    state.consecutiveNetworkFailures += 1;
    if (state.consecutiveNetworkFailures < this.#threshold) {
      return;
    }
    state.consecutiveNetworkFailures = 0;
    state.networkOpenings += 1;
    const held = Math.min(this.#networkCooldownFor(state.networkOpenings), this.#maxCooldownMs);
    state.networkRetryAt = Math.max(state.networkRetryAt, this.#now() + held);
  }

  /** Returns whether the browser is offline, calling `reconnected` once when it comes back. */
  #trackConnectivity(): boolean {
    if (this.#isOffline()) {
      this.#seenOffline = true;
      return true;
    }
    if (this.#seenOffline) {
      this.#seenOffline = false;
      this.reconnected();
    }
    return false;
  }

  #capHolds(): void {
    const latestRetryAfter = this.#now() + this.#maxRetryAfterHoldMs;
    const latestNetwork = this.#now() + this.#maxCooldownMs;
    for (const state of this.#origins.values()) {
      state.retryAt = Math.min(state.retryAt, latestRetryAfter);
      state.networkRetryAt = Math.min(state.networkRetryAt, latestNetwork);
    }
    for (const [key, retryAt] of this.#routes) {
      this.#routes.set(key, Math.min(retryAt, latestRetryAfter));
    }
  }

  #routeRetryAt(key: string): number {
    const retryAt = this.#routes.get(key);
    if (retryAt === undefined) return 0;
    if (this.#now() < retryAt) return retryAt;
    this.#routes.delete(key);
    return 0;
  }

  #networkCooldownFor(opening: number): number {
    const open = Math.min(
      this.#maxCooldownMs,
      this.#networkCooldownMs * EXPONENT_BASE ** (opening - 1),
    );
    const fraction = Math.max(0, Math.min(1, this.#random()));
    return open - Math.floor(open * (this.#jitterRatio * fraction));
  }

  #state(origin: string): OriginState {
    const existing = this.#origins.get(origin);
    if (existing !== undefined) {
      return existing;
    }
    const created: OriginState = {
      consecutiveNetworkFailures: 0,
      networkOpenings: 0,
      retryAt: 0,
      networkRetryAt: 0,
    };
    this.#origins.set(origin, created);
    return created;
  }
}

function routeKey(origin: string, route: string): string {
  return `${origin} ${route}`;
}
