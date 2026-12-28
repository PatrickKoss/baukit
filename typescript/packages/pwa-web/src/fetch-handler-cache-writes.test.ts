import { describe, expect, it, vi } from 'vitest';

import { CACHE_STRATEGIES } from './cache-strategy.js';
import {
  createFetchListener,
  type FetchLikeRequest,
  type FetchListenerPorts,
} from './fetch-handler.js';
import { dispatch } from './test-support/fetch-event.js';

const APP_ORIGIN = 'https://app.example.com';
const PAGE: FetchLikeRequest = { url: `${APP_ORIGIN}/plans`, mode: 'navigate' };
const STORED_PAGE = { appOrigin: APP_ORIGIN, storedPaths: ['/plans'] };
const ICON: FetchLikeRequest = { url: `${APP_ORIGIN}/icon.png` };
const QUOTA = new Error('quota exceeded');

interface Answer {
  readonly body: string;
  readonly headers: Headers;
}

function answerOf(body: string): Answer {
  return { body, headers: new Headers() };
}

type Listener = ReturnType<typeof createFetchListener<FetchLikeRequest, Answer>>;

async function answer(listener: Listener, request: FetchLikeRequest): Promise<string> {
  const response = await dispatch(listener, request);
  if (response === undefined) throw new Error('The listener left the request to the browser.');
  return response.body;
}

/** A cache with one entry per URL, and a network that the test answers. */
function browser(cached: Readonly<Record<string, string>> = {}) {
  const cache = new Map(Object.entries(cached).map(([url, body]) => [url, answerOf(body)]));
  const requests: { readonly resolve: (response: Answer) => void }[] = [];
  const putCache = vi.fn((_strategy: unknown, request: FetchLikeRequest, response: Answer) => {
    cache.set(request.url, response);
    return Promise.resolve();
  });
  const ports: FetchListenerPorts<FetchLikeRequest, Answer> = {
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
  const respond = async (index: number, body: string): Promise<void> => {
    await vi.waitFor(() => {
      expect(requests.length).toBeGreaterThan(index);
    });
    requests[index]?.resolve(answerOf(body));
  };
  return { cache, ports, putCache, respond };
}

function settled(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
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
        ...STORED_PAGE,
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

describe('answers that arrive in another order than their requests', () => {
  it('keeps the newer page when a slow older request answers after it', async () => {
    const { cache, ports, respond } = browser({ [PAGE.url]: 'old page' });
    const listener = createFetchListener({ ...STORED_PAGE, ports, networkTimeoutMs: 0 });

    await expect(answer(listener, PAGE)).resolves.toBe('old page');
    const reload = answer(listener, PAGE);
    await respond(1, 'page 2');
    await reload;
    await respond(0, 'page 1');
    await settled();

    expect(cache.get(PAGE.url)?.body).toBe('page 2');
  });

  it('keeps the newer file when an older background refresh answers after it', async () => {
    const { cache, ports, respond } = browser({ [ICON.url]: 'old icon' });
    const listener = createFetchListener({
      appOrigin: APP_ORIGIN,
      staticStrategy: CACHE_STRATEGIES.staleWhileRevalidate,
      ports,
    });

    await answer(listener, ICON);
    await answer(listener, ICON);
    await respond(1, 'icon 2');
    await settled();
    await respond(0, 'icon 1');
    await settled();

    expect(cache.get(ICON.url)?.body).toBe('icon 2');
  });

  it('stores the older answer when the newer request fails to be stored', async () => {
    const { cache, ports, putCache, respond } = browser({ [PAGE.url]: 'old page' });
    const listener = createFetchListener({ ...STORED_PAGE, ports, networkTimeoutMs: 0 });
    putCache.mockRejectedValueOnce(QUOTA);

    await answer(listener, PAGE);
    await answer(listener, PAGE);
    await respond(1, 'page 2');
    await settled();
    await respond(0, 'page 1');
    await settled();

    expect(cache.get(PAGE.url)?.body).toBe('page 1');
  });
});
