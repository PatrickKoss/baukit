import { afterEach, describe, expect, it, vi } from 'vitest';

import { OriginCooldown } from './cooldown.js';
import {
  ApiUnavailableError,
  HttpError,
  MockFetch,
  UNAVAILABLE_SCOPE_HEADER,
  createApiFetch,
} from './index.js';
import { requestFailure } from './request-failure.js';
import type { FetchImplementation } from './index.js';

const ORIGIN = 'https://api.example.test';

function failRun(cooldown: OriginCooldown, count: number): void {
  for (let index = 0; index < count; index += 1) {
    cooldown.recordNetworkFailure(ORIGIN);
  }
}

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('OriginCooldown', () => {
  it('doubles repeated network cooldowns up to the cap until a response arrives', () => {
    let nowMs = 0;
    const cooldown = new OriginCooldown(
      {
        networkFailureThreshold: 1,
        networkFailureCooldownMs: 1_000,
        maxCooldownMs: 3_000,
        random: () => 0,
      },
      () => nowMs,
    );

    const ends = [1_000, 2_000, 3_000, 3_000].map(() => {
      failRun(cooldown, 1);
      const end = cooldown.blockedUntil(ORIGIN) ?? 0;
      const length = end - nowMs;
      nowMs = end;
      return length;
    });
    expect(ends).toEqual([1_000, 2_000, 3_000, 3_000]);

    cooldown.recordResponse(ORIGIN);
    failRun(cooldown, 1);
    expect(cooldown.blockedUntil(ORIGIN)).toBe(nowMs + 1_000);
  });

  it('takes the jitter share off the network cooldown', () => {
    const cooldown = new OriginCooldown(
      { networkFailureThreshold: 1, jitterPercent: 20, random: () => 0.5 },
      () => 0,
    );

    failRun(cooldown, 1);

    expect(cooldown.blockedUntil(ORIGIN)).toBe(27_000);
  });

  it('caps a Retry-After hold with its own limit', () => {
    const cooldown = new OriginCooldown(
      { maxCooldownMs: 5_000, maxRetryAfterHoldMs: 60_000 },
      () => 0,
    );

    cooldown.coolDown(ORIGIN, 20_000);
    expect(cooldown.blockedUntil(ORIGIN)).toBe(20_000);

    cooldown.coolDown(ORIGIN, 90_000);
    expect(cooldown.blockedUntil(ORIGIN)).toBe(60_000);
  });

  it('holds no longer than its limits after the device clock was set back', () => {
    let nowMs = 1_000_000_000;
    const cooldown = new OriginCooldown(
      {
        networkFailureThreshold: 1,
        networkFailureCooldownMs: 30_000,
        maxCooldownMs: 30_000,
        maxRetryAfterHoldMs: 60_000,
        random: () => 0,
      },
      () => nowMs,
    );
    const route = 'GET /items';
    const other = 'https://other.example.test';
    cooldown.coolDown(ORIGIN, 20_000);
    cooldown.coolDown(ORIGIN, 20_000, route);
    cooldown.recordNetworkFailure(other);

    nowMs = 0;
    expect(cooldown.retryAfterUntil(ORIGIN)).toBe(60_000);
    expect(cooldown.blockedUntil(ORIGIN, route)).toBe(60_000);
    expect(cooldown.blockedUntil(other)).toBe(30_000);
    cooldown.recordNetworkFailure(other);
    cooldown.coolDown(ORIGIN, 5_000);

    nowMs = 30_000;
    expect(cooldown.blockedUntil(other)).toBeNull();
    nowMs = 60_000;
    expect(cooldown.blockedUntil(ORIGIN, route)).toBeNull();
  });

  it('ignores network failures while the browser is offline', () => {
    vi.stubGlobal('navigator', { onLine: false });
    const cooldown = new OriginCooldown({ networkFailureThreshold: 1 }, () => 0);

    failRun(cooldown, 3);

    expect(cooldown.blockedUntil(ORIGIN)).toBeNull();
  });

  it('clears network cooldowns once it sees the browser back online and keeps Retry-After holds', () => {
    const connection = { onLine: true };
    vi.stubGlobal('navigator', connection);
    const cooldown = new OriginCooldown({ networkFailureThreshold: 1, random: () => 0 }, () => 0);
    const other = 'https://other.example.test';
    failRun(cooldown, 1);
    cooldown.coolDown(other, 5_000);

    connection.onLine = false;
    expect(cooldown.blockedUntil(ORIGIN)).toBe(30_000);
    connection.onLine = true;

    expect(cooldown.blockedUntil(ORIGIN)).toBeNull();
    expect(cooldown.blockedUntil(other)).toBe(5_000);
  });

  it('ignores network failures while a custom isOffline reports offline', () => {
    vi.stubGlobal('navigator', {});
    const cooldown = new OriginCooldown(
      { networkFailureThreshold: 1, isOffline: () => true },
      () => 0,
    );

    failRun(cooldown, 3);

    expect(cooldown.blockedUntil(ORIGIN)).toBeNull();
  });

  it('clears the network hold when reconnected after a custom isOffline period', () => {
    vi.stubGlobal('navigator', {});
    let offline = false;
    const cooldown = new OriginCooldown(
      { networkFailureThreshold: 1, random: () => 0, isOffline: () => offline },
      () => 0,
    );
    failRun(cooldown, 1);
    expect(cooldown.blockedUntil(ORIGIN)).toBe(30_000);

    offline = true;
    failRun(cooldown, 3);
    offline = false;
    cooldown.reconnected();

    expect(cooldown.blockedUntil(ORIGIN)).toBeNull();
  });

  it('keeps network cooldowns while the browser stays online', () => {
    vi.stubGlobal('navigator', { onLine: true });
    const cooldown = new OriginCooldown({ networkFailureThreshold: 1, random: () => 0 }, () => 0);
    failRun(cooldown, 1);

    expect(cooldown.blockedUntil(ORIGIN)).toBe(30_000);
    expect(cooldown.blockedUntil(ORIGIN)).toBe(30_000);
  });

  it('holds only the route a route-scoped Retry-After answered', () => {
    const cooldown = new OriginCooldown({}, () => 0);

    cooldown.coolDown(ORIGIN, 5_000, 'POST /v1/items');

    expect(cooldown.blockedUntil(ORIGIN, 'POST /v1/items')).toBe(5_000);
    expect(cooldown.blockedUntil(ORIGIN, 'GET /v1/items')).toBeNull();
    expect(cooldown.blockedUntil(ORIGIN)).toBeNull();
  });

  it('drops an expired route hold when it is read', () => {
    let nowMs = 0;
    const cooldown = new OriginCooldown({}, () => nowMs);
    cooldown.coolDown(ORIGIN, 5_000, 'GET /v1/items/123');
    const deleted = vi.spyOn(Map.prototype, 'delete');

    nowMs = 6_000;
    expect(cooldown.blockedUntil(ORIGIN, 'GET /v1/items/123')).toBeNull();

    expect(deleted).toHaveBeenCalledWith(`${ORIGIN} GET /v1/items/123`);
  });

  it('rejects a jitter share above 100 percent', () => {
    expect(() => new OriginCooldown({ jitterPercent: 101 }, () => 0)).toThrow(/jitterPercent/);
  });
});

describe('shared cooldown', () => {
  const options = { baseUrl: `${ORIGIN}/v1`, environment: 'test', retry: false } as const;
  const START = Date.UTC(2026, 0, 1);
  const unavailable = (): Response =>
    new Response(null, {
      status: 503,
      headers: { 'retry-after': '5', [UNAVAILABLE_SCOPE_HEADER]: 'service' },
    });

  it('makes a Retry-After seen by one runtime fail fast on another', async () => {
    const cooldown = new OriginCooldown({}, () => START);
    const first = new MockFetch().enqueue(unavailable());
    const second = new MockFetch().enqueueJson({});
    const erasure = createApiFetch({ ...options, fetch: first.fetch, cooldown, now: () => START });
    const app = createApiFetch({ ...options, fetch: second.fetch, cooldown, now: () => START });

    const direct = await erasure('/me', { method: 'DELETE' }).catch((error: unknown) => error);
    expect(direct).toBeInstanceOf(HttpError);
    expect(requestFailure(direct)).toEqual({ code: 'unavailable', retryAt: START + 5_000 });
    const caught = await app('/items').catch((error: unknown) => error);

    expect(caught).toBeInstanceOf(ApiUnavailableError);
    expect(caught).toMatchObject({
      retryAt: START + 5_000,
      scope: 'origin',
      reason: 'retry-after',
    });
    expect(second.requests).toHaveLength(0);
  });

  it.each([
    { what: 'the network failures', networkHoldMs: 30_000, reason: 'network' },
    { what: 'the server', networkHoldMs: 1_000, reason: 'retry-after' },
  ])('names $what as the reason when that hold lasts longer', async ({ networkHoldMs, reason }) => {
    const cooldown = new OriginCooldown(
      { networkFailureThreshold: 1, networkFailureCooldownMs: networkHoldMs, jitterPercent: 0 },
      () => START,
    );
    const mock = new MockFetch();
    const app = createApiFetch({ ...options, fetch: mock.fetch, cooldown, now: () => START });
    cooldown.coolDown(ORIGIN, 5_000);
    cooldown.recordNetworkFailure(ORIGIN);

    await expect(app('/items')).rejects.toMatchObject({
      reason,
      retryAt: START + Math.max(networkHoldMs, 5_000),
    });
    expect(mock.requests).toHaveLength(0);
  });

  it('scopes a 429 Retry-After to the method and path, ignoring the query', async () => {
    const cooldown = new OriginCooldown({}, () => START);
    const mock = new MockFetch()
      .enqueue(new Response(null, { status: 429, headers: { 'retry-after': '5' } }))
      .enqueueJson({});
    const app = createApiFetch({ ...options, fetch: mock.fetch, cooldown, now: () => START });

    await expect(app('/items?page=1')).rejects.toBeInstanceOf(HttpError);
    const sameRoute = await app('/items?page=2').catch((error: unknown) => error);
    expect(sameRoute).toMatchObject({
      retryAt: START + 5_000,
      scope: 'route',
      reason: 'retry-after',
    });
    expect(sameRoute).toBeInstanceOf(ApiUnavailableError);

    await expect(app('/items', { method: 'POST' })).resolves.toHaveProperty('status', 200);
    expect(mock.requests).toHaveLength(2);
  });

  it('sends a write to another route while a read retries its 503 with Retry-After', async () => {
    vi.useFakeTimers({ now: START });
    const statuses: number[] = [];
    const fetch: FetchImplementation = (input) => {
      const request = input as Request;
      const failing = request.method === 'GET';
      statuses.push(failing ? 503 : 200);
      return Promise.resolve(
        failing
          ? new Response(null, { status: 503, headers: { 'retry-after': '5' } })
          : new Response('{}'),
      );
    };
    const app = createApiFetch({ baseUrl: options.baseUrl, environment: 'test', fetch });
    const agree = (): Promise<Response> => app('/me/consents/terms', { method: 'PUT', body: '{}' });

    const credits = app('/me/credits').catch((error: unknown) => error);
    await vi.advanceTimersByTimeAsync(0);
    for (let attempt = 1; attempt <= 3; attempt += 1) {
      await expect(agree()).resolves.toHaveProperty('status', 200);
      if (attempt < 3) await vi.advanceTimersByTimeAsync(5_000);
    }

    expect(await credits).toBeInstanceOf(HttpError);
    expect(statuses).toEqual([503, 200, 503, 200, 503, 200]);
    await expect(app('/me/credits')).rejects.toMatchObject({ scope: 'route' });
  });

  it('keeps a cooldown per runtime by default', async () => {
    const first = new MockFetch().enqueue(unavailable());
    const second = new MockFetch().enqueueJson({});
    const erasure = createApiFetch({ ...options, fetch: first.fetch, now: () => START });
    const app = createApiFetch({ ...options, fetch: second.fetch, now: () => START });

    await expect(erasure('/me', { method: 'DELETE' })).rejects.toBeInstanceOf(HttpError);

    await expect(app('/items')).resolves.toHaveProperty('status', 200);
    expect(second.requests).toHaveLength(1);
  });
});
