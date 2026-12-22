import { describe, expect, it, vi } from 'vitest';

import { CACHE_STRATEGIES } from './cache-strategy.js';
import {
  createFetchListener,
  type FetchLikeRequest,
  type FetchListenerOptions,
} from './fetch-handler.js';

const APP_ORIGIN = 'https://app.example.com';
const PAGE: FetchLikeRequest = { url: `${APP_ORIGIN}/plans`, mode: 'navigate' };
const ICON: FetchLikeRequest = { url: `${APP_ORIGIN}/icon.png` };
const QUOTA = new Error('quota exceeded');

type Listener = ReturnType<typeof createFetchListener<FetchLikeRequest, string>>;

function answer(listener: Listener, request: FetchLikeRequest): Promise<string> {
  return new Promise((resolve, reject) => {
    listener({
      request,
      respondWith: (response) => {
        response.then(resolve, reject);
      },
    });
  });
}

/** A cache with one entry per URL, and a network that the test answers. */
function browser(cached: Readonly<Record<string, string>> = {}) {
  const cache = new Map(Object.entries(cached));
  const requests: { readonly resolve: (response: string) => void }[] = [];
  const putCache = vi.fn((_strategy: unknown, request: FetchLikeRequest, response: string) => {
    cache.set(request.url, response);
    return Promise.resolve();
  });
  const ports: FetchListenerOptions<FetchLikeRequest, string>['ports'] = {
    fetch: () =>
      new Promise((resolve) => {
        requests.push({ resolve });
      }),
    matchCache: (request) =>
      Promise.resolve(cache.get(typeof request === 'string' ? request : request.url)),
    putCache,
    isCacheable: () => true,
    cloneResponse: (response) => response,
  };
  const respond = async (index: number, response: string): Promise<void> => {
    await vi.waitFor(() => {
      expect(requests.length).toBeGreaterThan(index);
    });
    requests[index]?.resolve(response);
  };
  return { cache, ports, putCache, respond };
}

describe('a cache that refuses the write', () => {
  it.each([
    ['network-first', PAGE, CACHE_STRATEGIES.cacheFirst],
    ['cache-first', ICON, CACHE_STRATEGIES.cacheFirst],
    ['stale-while-revalidate', ICON, CACHE_STRATEGIES.staleWhileRevalidate],
  ] as const)(
    'does not keep the %s answer from the page',
    async (_name, request, staticStrategy) => {
      const { ports, putCache, respond } = browser({ [PAGE.url]: 'old page' });
      putCache.mockRejectedValue(QUOTA);
      const onRevalidateError = vi.fn();
      const listener = createFetchListener({
        appOrigin: APP_ORIGIN,
        staticStrategy,
        ports,
        onRevalidateError,
      });

      const response = answer(listener, request);
      await respond(0, 'fresh');

      await expect(response).resolves.toBe('fresh');
      expect(onRevalidateError).toHaveBeenCalledWith(QUOTA);
    },
  );
});
