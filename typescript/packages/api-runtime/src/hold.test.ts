import { describe, expect, it } from 'vitest';

import {
  createApiClient,
  createApiFetch,
  HttpError,
  MockFetch,
  NetworkError,
  OriginCooldown,
  type ApiRuntimeOptions,
} from './index.js';

const ORIGIN = 'https://api.example.test';
const START = 1_000_000;
const HOLD_MS = 30_000;
const PASS = { passNetworkHold: true };

interface Paths {
  '/items': { get: { responses: { 200: { content: { 'application/json': unknown } } } } };
}

function setup(retry: ApiRuntimeOptions['retry'] = false) {
  const clock = { now: START };
  const mock = new MockFetch();
  const options: ApiRuntimeOptions = {
    baseUrl: ORIGIN,
    environment: 'test',
    fetch: mock.fetch,
    retry,
    cooldown: {
      networkFailureThreshold: 1,
      networkFailureCooldownMs: HOLD_MS,
      random: () => 0,
    },
    now: () => clock.now,
  };
  return { clock, mock, options, api: createApiFetch(options) };
}

function offline(): TypeError {
  return new TypeError('offline');
}

describe('passNetworkHold', () => {
  it('sends a request while network failures hold the origin, and its response ends the hold', async () => {
    const { api, mock } = setup();
    mock.enqueue(offline()).enqueueJson({}).enqueueJson({});
    await expect(api('/items')).rejects.toBeInstanceOf(NetworkError);
    await expect(api('/items')).rejects.toMatchObject({ retryAt: START + HOLD_MS });

    await expect(api('/items', PASS)).resolves.toHaveProperty('status', 200);

    await expect(api('/other')).resolves.toHaveProperty('status', 200);
    expect(mock.requests).toHaveLength(3);
  });

  it('neither lengthens nor ends the hold when its request fails', async () => {
    const { api, clock, mock } = setup();
    mock.enqueue(offline()).enqueue(offline()).enqueue(offline()).enqueueJson({});
    await expect(api('/items')).rejects.toBeInstanceOf(NetworkError);
    clock.now += 1_000;

    await expect(api('/items', PASS)).rejects.toBeInstanceOf(NetworkError);
    await expect(api('/items', PASS)).rejects.toBeInstanceOf(NetworkError);

    await expect(api('/items')).rejects.toMatchObject({ retryAt: START + HOLD_MS });
    clock.now = START + HOLD_MS;
    await expect(api('/items')).resolves.toHaveProperty('status', 200);
  });

  it('starts a hold like any request when none is there to pass', async () => {
    const { api, mock } = setup();
    mock.enqueue(offline());

    await expect(api('/items', PASS)).rejects.toBeInstanceOf(NetworkError);

    await expect(api('/items')).rejects.toMatchObject({ retryAt: START + HOLD_MS });
  });

  it.each([
    { scope: 'route', route: 'GET /items' },
    { scope: 'origin', route: undefined },
  ])('never passes a Retry-After that holds the $scope', async ({ scope, route }) => {
    const { mock, options } = setup();
    const cooldown = new OriginCooldown({ networkFailureThreshold: 1 }, () => START);
    cooldown.recordNetworkFailure(ORIGIN);
    cooldown.coolDown(ORIGIN, 5_000, route);
    const api = createApiFetch({ ...options, cooldown });

    await expect(api('/items', PASS)).rejects.toMatchObject({ retryAt: START + 5_000, scope });

    expect(mock.requests).toHaveLength(0);
  });

  it('keeps the Retry-After that a passing request receives', async () => {
    const { api, mock } = setup();
    mock
      .enqueue(offline())
      .enqueue(new Response(null, { status: 503, headers: { 'retry-after': '60' } }));
    await expect(api('/items')).rejects.toBeInstanceOf(NetworkError);
    await expect(api('/items', PASS)).rejects.toBeInstanceOf(HttpError);

    await expect(api('/items', PASS)).rejects.toMatchObject({ retryAt: START + 60_000 });
  });

  it('retries a passing request like any other', async () => {
    const { api, mock } = setup({ maxRetries: 1, sleep: () => Promise.resolve() });
    mock.enqueue(offline());
    await expect(api('/items')).rejects.toMatchObject({ scope: 'origin' });
    mock.enqueue(offline()).enqueueJson({});

    await expect(api('/items', PASS)).resolves.toHaveProperty('status', 200);
    expect(mock.requests).toHaveLength(3);
  });

  it('works as an option of a generated client', async () => {
    const { mock, options } = setup();
    const client = createApiClient<Paths>(options);
    mock.enqueue(offline()).enqueueJson({ items: [] });
    await expect(client.GET('/items')).rejects.toBeInstanceOf(NetworkError);

    const { data } = await client.GET('/items', PASS);

    expect(data).toEqual({ items: [] });
  });
});
