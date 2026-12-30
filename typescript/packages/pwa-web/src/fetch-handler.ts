import {
  CACHE_STRATEGIES,
  decideCacheStrategyDecision,
  type CacheStrategy,
  type CacheStrategyDecision,
  type CacheStrategyOptions,
  type CacheStrategyRequest,
} from './cache-strategy.js';
import { mayStore, type FetchLikeResponse } from './response-storage.js';
import { createWriteOrder } from './write-order.js';

export interface FetchLikeRequest extends CacheStrategyRequest {
  readonly url: string;
}

/** The part of a service worker's `FetchEvent` that the listener uses. */
export interface FetchLikeEvent<TRequest extends FetchLikeRequest, TResponse> {
  readonly request: TRequest;
  respondWith(response: Promise<TResponse>): void;
  /** Keeps the worker alive while a late answer is fetched and stored after the page got its copy. */
  waitUntil(work: Promise<unknown>): void;
}

export interface FetchListenerPorts<
  TRequest extends FetchLikeRequest,
  TResponse extends FetchLikeResponse,
> {
  readonly fetch: (request: TRequest, init?: { readonly cache?: 'no-store' }) => Promise<TResponse>;
  readonly matchCache: (request: TRequest | string) => Promise<TResponse | undefined>;
  readonly putCache: (
    strategy: CacheStrategy,
    request: TRequest,
    response: TResponse,
  ) => Promise<void>;
  /** Can only refuse more answers. The listener has already refused those that must not be kept. */
  readonly isCacheable: (response: TResponse) => boolean;
  readonly cloneResponse: (response: TResponse) => TResponse;
}

export interface FetchListenerOptions<
  TRequest extends FetchLikeRequest,
  TResponse extends FetchLikeResponse,
> extends CacheStrategyOptions {
  readonly ports: FetchListenerPorts<TRequest, TResponse>;
  /** Gets the failures that the page does not see: a background refresh or a cache write. */
  readonly onRevalidateError?: (error: unknown) => void;
  /**
   * How long network-first waits before serving a cached copy, or `navigationTimeoutFallback` for a
   * navigation, in milliseconds. The late response still updates the cache. Defaults to 4,000;
   * `false` waits for the network.
   */
  readonly networkTimeoutMs?: number | false;
}

const DEFAULT_NETWORK_TIMEOUT_MS = 4_000;
const NETWORK_TIMEOUT = Symbol('network-timeout');

function normalizeNetworkTimeout(timeoutMs: number | false | undefined): number | null {
  if (timeoutMs === false) {
    return null;
  }
  const value = timeoutMs ?? DEFAULT_NETWORK_TIMEOUT_MS;
  if (!Number.isFinite(value) || value < 0) {
    throw new RangeError('networkTimeoutMs must be a finite non-negative number');
  }
  return value;
}

async function raceTimeout<T>(
  promise: Promise<T>,
  timeoutMs: number | null,
): Promise<T | typeof NETWORK_TIMEOUT> {
  if (timeoutMs === null) {
    return promise;
  }
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<typeof NETWORK_TIMEOUT>((resolve) => {
    timer = setTimeout(() => {
      resolve(NETWORK_TIMEOUT);
    }, timeoutMs);
  });
  try {
    return await Promise.race([promise, timeout]);
  } finally {
    clearTimeout(timer);
  }
}

type ReportError = (error: unknown) => void;

interface CacheAccess<TResponse> {
  /** The entry under the address of the request, when the decision allows one. */
  readonly ownEntry: () => Promise<TResponse | undefined>;
  readonly entryAfterFailure: () => Promise<TResponse | undefined>;
  readonly entryAfterTimeout: () => Promise<TResponse | undefined>;
  /** Returns the network response also when the cache refuses it, for example because it is full. */
  readonly fetchAndStore: () => Promise<TResponse>;
}

export function createCacheAccess<
  TRequest extends FetchLikeRequest,
  TResponse extends FetchLikeResponse,
>(
  ports: FetchListenerPorts<TRequest, TResponse>,
  reportError: ReportError,
): (request: TRequest, decision: CacheStrategyDecision) => CacheAccess<TResponse> {
  const startTurn = createWriteOrder();
  return (request, decision) => {
    const { strategy, entry } = decision;
    const ownEntry = async (): Promise<TResponse | undefined> =>
      entry === 'none' ? undefined : ports.matchCache(request);
    const ownEntryOr = async (page: string | undefined): Promise<TResponse | undefined> =>
      (await ownEntry()) ?? (page === undefined ? undefined : ports.matchCache(page));
    const fetchAndStore = async (): Promise<TResponse> => {
      const turn = startTurn(`${strategy} ${request.url}`);
      try {
        const response = await ports.fetch(request);
        if (mayStore(response, entry) && ports.isCacheable(response)) {
          await turn
            .write(async () => ports.putCache(strategy, request, ports.cloneResponse(response)))
            .catch(reportError);
        }
        return response;
      } finally {
        turn.end();
      }
    };
    return {
      ownEntry,
      entryAfterFailure: () => ownEntryOr(decision.navigationFallback),
      entryAfterTimeout: () => ownEntryOr(decision.navigationTimeoutFallback),
      fetchAndStore,
    };
  };
}

/** Returns the stored answer, or fetches the request and stores its answer. */
export async function cacheFirst<TResponse>(cache: CacheAccess<TResponse>): Promise<TResponse> {
  return (await cache.ownEntry()) ?? cache.fetchAndStore();
}

type KeepAlive = (work: Promise<unknown>) => void;

async function networkFirst<TResponse>(
  cache: CacheAccess<TResponse>,
  timeoutMs: number | null,
  reportError: ReportError,
  keepAlive: KeepAlive,
): Promise<TResponse> {
  const network = cache.fetchAndStore();
  keepAlive(network);
  try {
    const first = await raceTimeout(network, timeoutMs);
    if (first !== NETWORK_TIMEOUT) {
      return first;
    }
    const copy = await cache.entryAfterTimeout();
    if (copy === undefined) {
      return await network;
    }
    network.catch(reportError);
    return copy;
  } catch (error) {
    const copy = await cache.entryAfterFailure();
    if (copy === undefined) {
      throw error;
    }
    return copy;
  }
}

async function staleWhileRevalidate<TResponse>(
  cache: CacheAccess<TResponse>,
  reportError: ReportError,
  keepAlive: KeepAlive,
): Promise<TResponse> {
  const cached = await cache.ownEntry();
  const revalidate = cache.fetchAndStore();
  keepAlive(revalidate);

  if (cached === undefined) {
    return revalidate;
  }

  revalidate.catch(reportError);
  return cached;
}

/** Answers the event at once, because a browser refuses `waitUntil` once the listener returned. */
function respond<TResponse>(
  event: Pick<FetchLikeEvent<FetchLikeRequest, TResponse>, 'respondWith' | 'waitUntil'>,
  answer: (keepAlive: KeepAlive) => Promise<TResponse>,
): void {
  const works: Promise<unknown>[] = [];
  const response = answer((work) => {
    works.push(work);
  });
  event.respondWith(response);
  event.waitUntil(Promise.allSettled([response]).then(() => Promise.allSettled(works)));
}

/**
 * Returns the `fetch` event listener of a service worker. It answers GET requests to the app and to
 * `cachedOrigins`, and leaves every request with the strategy `browser` alone. A body fetched again
 * can lose its content type, so that includes every other method.
 */
export function createFetchListener<
  TRequest extends FetchLikeRequest,
  TResponse extends FetchLikeResponse,
>(
  options: FetchListenerOptions<TRequest, TResponse>,
): (event: FetchLikeEvent<TRequest, TResponse>) => void {
  const { ports, onRevalidateError, networkTimeoutMs, ...strategyOptions } = options;
  const timeoutMs = normalizeNetworkTimeout(networkTimeoutMs);
  const reportError: ReportError = (error) => {
    onRevalidateError?.(error);
  };
  const cacheFor = createCacheAccess(ports, reportError);

  return (event) => {
    const { request } = event;
    const decision = decideCacheStrategyDecision(request, strategyOptions);
    switch (decision.strategy) {
      case CACHE_STRATEGIES.browser:
        return;
      case CACHE_STRATEGIES.networkOnly:
        event.respondWith(ports.fetch(request, { cache: 'no-store' }));
        return;
      case CACHE_STRATEGIES.cacheFirst:
        event.respondWith(cacheFirst(cacheFor(request, decision)));
        return;
      case CACHE_STRATEGIES.staleWhileRevalidate:
        respond(event, (keepAlive) =>
          staleWhileRevalidate(cacheFor(request, decision), reportError, keepAlive),
        );
        return;
      case CACHE_STRATEGIES.networkFirst:
        respond(event, (keepAlive) =>
          networkFirst(cacheFor(request, decision), timeoutMs, reportError, keepAlive),
        );
        return;
    }
  };
}
