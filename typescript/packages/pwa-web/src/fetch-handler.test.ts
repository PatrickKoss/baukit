import { describe, expect, it, vi } from 'vitest';

import { CACHE_STRATEGIES, type CacheStrategy } from './cache-strategy.js';
import {
  createFetchListener,
  type FetchLikeEvent,
  type FetchLikeRequest,
  type FetchListenerPorts,
} from './fetch-handler.js';

const APP_ORIGIN = 'https://app.example.com';

const headers = new Headers();

interface TestResponse {
  readonly body: string;
  readonly headers: Headers;
  readonly cacheable?: boolean;
}

interface Harness {
  readonly ports: FetchListenerPorts<FetchLikeRequest, TestResponse>;
  readonly puts: { strategy: CacheStrategy; url: string; body: string }[];
  readonly fetchCalls: { url: string; noStore: boolean }[];
  readonly matchCalls: string[];
}

function harness(overrides: {
  cached?: TestResponse;
  cachedByUrl?: Readonly<Record<string, TestResponse>>;
  network?: TestResponse | (() => Promise<TestResponse>);
}): Harness {
  const puts: Harness['puts'] = [];
  const fetchCalls: Harness['fetchCalls'] = [];
  const matchCalls: string[] = [];
  const network = overrides.network ?? { body: 'network', headers };

  return {
    puts,
    fetchCalls,
    matchCalls,
    ports: {
      fetch: async (request, init) => {
        fetchCalls.push({ url: request.url, noStore: init?.cache === 'no-store' });
        return typeof network === 'function' ? network() : network;
      },
      matchCache: (request) => {
        const url = typeof request === 'string' ? request : request.url;
        matchCalls.push(url);
        return Promise.resolve(overrides.cachedByUrl?.[url] ?? overrides.cached);
      },
      putCache: (strategy, request, response) => {
        puts.push({ strategy, url: request.url, body: response.body });
        return Promise.resolve();
      },
      isCacheable: (response) => response.cacheable !== false,
      cloneResponse: (response) => ({ ...response }),
    },
  };
}

function dispatch(
  listener: (event: FetchLikeEvent<FetchLikeRequest, TestResponse>) => void,
  request: FetchLikeRequest,
): Promise<TestResponse> | undefined {
  let response: Promise<TestResponse> | undefined;
  listener({
    request,
    respondWith: (value) => {
      response = value;
    },
  });
  return response;
}

describe('createFetchListener', () => {
  it('bypasses the cache for a never-cached path', async () => {
    const { ports, fetchCalls, puts } = harness({ cached: { body: 'stale', headers } });
    const listener = createFetchListener({
      appOrigin: APP_ORIGIN,
      neverCachedPathPrefixes: ['/api/v1/sync'],
      ports,
    });

    await expect(dispatch(listener, { url: `${APP_ORIGIN}/api/v1/sync/pull` })).resolves.toEqual({
      body: 'network',
      headers,
    });
    expect(fetchCalls).toEqual([{ url: `${APP_ORIGIN}/api/v1/sync/pull`, noStore: true }]);
    expect(puts).toEqual([]);
  });

  it.each([
    { name: 'a session route', request: { url: `${APP_ORIGIN}/auth/session/refresh` } },
    {
      name: 'an authorized API request',
      request: {
        url: `${APP_ORIGIN}/api/v1/me`,
        headers: new Headers({ authorization: 'Bearer token' }),
      },
    },
  ])('neither reads nor writes the cache for $name', async ({ request }) => {
    const { ports, fetchCalls, puts, matchCalls } = harness({ cached: { body: 'stale', headers } });
    const listener = createFetchListener({ appOrigin: APP_ORIGIN, ports });

    await expect(dispatch(listener, request)).resolves.toEqual({ body: 'network', headers });
    expect(fetchCalls).toEqual([{ url: request.url, noStore: true }]);
    expect(puts).toEqual([]);
    expect(matchCalls).toEqual([]);
  });

  it.each(['POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS'])(
    'leaves a %s request to the browser',
    (method) => {
      const { ports, fetchCalls, matchCalls } = harness({ cached: { body: 'stale', headers } });
      const respondWith = vi.fn();
      const listener = createFetchListener({
        appOrigin: APP_ORIGIN,
        neverCachedPathPrefixes: ['/csp-reports'],
        ports,
      });

      listener({ request: { url: `${APP_ORIGIN}/csp-reports`, method }, respondWith });

      expect(respondWith).not.toHaveBeenCalled();
      expect(fetchCalls).toEqual([]);
      expect(matchCalls).toEqual([]);
    },
  );

  it('serves a cache-first hit without touching the network', async () => {
    const { ports, fetchCalls } = harness({ cached: { body: 'cached-icon', headers } });
    const listener = createFetchListener({ appOrigin: APP_ORIGIN, ports });

    await expect(dispatch(listener, { url: `${APP_ORIGIN}/icon.png` })).resolves.toEqual({
      body: 'cached-icon',
      headers,
    });
    expect(fetchCalls).toEqual([]);
  });

  it('fetches and stores a cache-first miss', async () => {
    const { ports, puts } = harness({});
    const listener = createFetchListener({ appOrigin: APP_ORIGIN, ports });

    await expect(dispatch(listener, { url: `${APP_ORIGIN}/icon.png` })).resolves.toEqual({
      body: 'network',
      headers,
    });
    expect(puts).toEqual([
      { strategy: CACHE_STRATEGIES.cacheFirst, url: `${APP_ORIGIN}/icon.png`, body: 'network' },
    ]);
  });

  it('does not store an uncacheable cache-first response', async () => {
    const { ports, puts } = harness({ network: { body: 'error', headers, cacheable: false } });
    const listener = createFetchListener({ appOrigin: APP_ORIGIN, ports });

    await expect(dispatch(listener, { url: `${APP_ORIGIN}/icon.png` })).resolves.toEqual({
      body: 'error',
      headers,
      cacheable: false,
    });
    expect(puts).toEqual([]);
  });

  it('stores a successful network-first response', async () => {
    const { ports, puts } = harness({});
    const listener = createFetchListener({
      appOrigin: APP_ORIGIN,
      storedPaths: ['/plans'],
      ports,
    });

    await expect(
      dispatch(listener, { url: `${APP_ORIGIN}/plans`, mode: 'navigate' }),
    ).resolves.toEqual({
      body: 'network',
      headers,
    });
    expect(puts).toEqual([
      { strategy: CACHE_STRATEGIES.networkFirst, url: `${APP_ORIGIN}/plans`, body: 'network' },
    ]);
  });

  it('falls back to the cache when a network-first fetch fails', async () => {
    const { ports } = harness({
      cached: { body: 'shell', headers },
      network: () => Promise.reject(new Error('offline')),
    });
    const listener = createFetchListener({
      appOrigin: APP_ORIGIN,
      storedPaths: ['/plans'],
      ports,
    });

    await expect(
      dispatch(listener, { url: `${APP_ORIGIN}/plans`, mode: 'navigate' }),
    ).resolves.toEqual({
      body: 'shell',
      headers,
    });
  });

  it('uses the configured app shell after a navigation request misses the cache', async () => {
    const { ports, matchCalls } = harness({
      cachedByUrl: { '/index.html': { body: 'app-shell', headers } },
      network: () => Promise.reject(new Error('offline')),
    });
    const listener = createFetchListener({
      appOrigin: APP_ORIGIN,
      navigationFallback: '/index.html',
      ports,
    });

    await expect(
      dispatch(listener, { url: `${APP_ORIGIN}/plans/active`, mode: 'navigate' }),
    ).resolves.toEqual({
      body: 'app-shell',
      headers,
    });
    expect(matchCalls).toEqual(['/index.html']);
  });

  it.each([
    ['an API route', '/api/v1/me', { navigationFallback: '/index.html' }],
    ['an app without a fallback', '/plans', {}],
  ])('leaves a navigation to the browser for %s', (_name, path, options) => {
    const { ports, fetchCalls, matchCalls } = harness({});
    const listener = createFetchListener({ appOrigin: APP_ORIGIN, ...options, ports });

    expect(dispatch(listener, { url: `${APP_ORIGIN}${path}`, mode: 'navigate' })).toBeUndefined();
    expect(fetchCalls).toEqual([]);
    expect(matchCalls).toEqual([]);
  });

  it('does not use the navigation fallback for a non-navigation request', async () => {
    const { ports, matchCalls } = harness({
      cachedByUrl: { '/index.html': { body: 'app-shell', headers } },
      network: () => Promise.reject(new Error('offline')),
    });
    const listener = createFetchListener({
      appOrigin: APP_ORIGIN,
      defaultStrategy: CACHE_STRATEGIES.networkFirst,
      navigationFallback: '/index.html',
      ports,
    });

    await expect(dispatch(listener, { url: `${APP_ORIGIN}/plans` })).rejects.toThrow('offline');
    expect(matchCalls).toEqual([`${APP_ORIGIN}/plans`]);
  });

  it('rethrows when a network-first fetch fails with nothing cached', async () => {
    const { ports } = harness({ network: () => Promise.reject(new Error('offline')) });
    const listener = createFetchListener({
      appOrigin: APP_ORIGIN,
      apiStrategy: CACHE_STRATEGIES.networkFirst,
      ports,
    });

    await expect(dispatch(listener, { url: `${APP_ORIGIN}/api/v1/me` })).rejects.toThrow('offline');
  });

  it('returns the cached response and revalidates in the background', async () => {
    const { ports, puts } = harness({ cached: { body: 'stale', headers } });
    const listener = createFetchListener({
      appOrigin: APP_ORIGIN,
      staticStrategy: CACHE_STRATEGIES.staleWhileRevalidate,
      ports,
    });

    await expect(dispatch(listener, { url: `${APP_ORIGIN}/icon.png` })).resolves.toEqual({
      body: 'stale',
      headers,
    });
    await vi.waitFor(() => {
      expect(puts).toEqual([
        {
          strategy: CACHE_STRATEGIES.staleWhileRevalidate,
          url: `${APP_ORIGIN}/icon.png`,
          body: 'network',
        },
      ]);
    });
  });

  it('awaits the network on a stale-while-revalidate miss', async () => {
    const { ports, puts } = harness({});
    const listener = createFetchListener({
      appOrigin: APP_ORIGIN,
      staticStrategy: CACHE_STRATEGIES.staleWhileRevalidate,
      ports,
    });

    await expect(dispatch(listener, { url: `${APP_ORIGIN}/icon.png` })).resolves.toEqual({
      body: 'network',
      headers,
    });
    expect(puts).toHaveLength(1);
  });

  it('reports a background revalidation failure instead of rejecting', async () => {
    const onRevalidateError = vi.fn();
    const { ports } = harness({
      cached: { body: 'stale', headers },
      network: () => Promise.reject(new Error('offline')),
    });
    const listener = createFetchListener({
      appOrigin: APP_ORIGIN,
      staticStrategy: CACHE_STRATEGIES.staleWhileRevalidate,
      ports,
      onRevalidateError,
    });

    await expect(dispatch(listener, { url: `${APP_ORIGIN}/icon.png` })).resolves.toEqual({
      body: 'stale',
      headers,
    });
    await vi.waitFor(() => {
      expect(onRevalidateError).toHaveBeenCalledWith(new Error('offline'));
    });
  });

  it('swallows a background revalidation failure with no reporter', async () => {
    const { ports } = harness({
      cached: { body: 'stale', headers },
      network: () => Promise.reject(new Error('offline')),
    });
    const listener = createFetchListener({
      appOrigin: APP_ORIGIN,
      staticStrategy: CACHE_STRATEGIES.staleWhileRevalidate,
      ports,
    });

    await expect(dispatch(listener, { url: `${APP_ORIGIN}/icon.png` })).resolves.toEqual({
      body: 'stale',
      headers,
    });
  });
});
