import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { CACHE_STRATEGIES } from './cache-strategy.js';
import { createFetchListener } from './fetch-handler.js';
import { dispatchFetch } from './test-support/fetch-event.js';

const APP_ORIGIN = 'https://app.example.com';
const TIMEOUT_MS = 100;
const headers = new Headers();
const CACHED = { body: 'cached', headers };

function openWorker(findEntry: () => Promise<typeof CACHED | undefined>) {
  const stored: string[] = [];
  let answerNetwork: (body: string) => void = () => undefined;
  let failNetwork: (error: Error) => void = () => undefined;
  let finishWrite: () => void = () => undefined;
  const network = new Promise<typeof CACHED>((resolve, reject) => {
    answerNetwork = (body) => {
      resolve({ body, headers });
    };
    failNetwork = reject;
  });
  const listener = createFetchListener({
    appOrigin: APP_ORIGIN,
    storedPaths: ['/plans'],
    staticStrategy: CACHE_STRATEGIES.staleWhileRevalidate,
    networkTimeoutMs: TIMEOUT_MS,
    ports: {
      fetch: () => network,
      matchCache: findEntry,
      putCache: async (_strategy, _request, { body }) => {
        await new Promise<void>((resolve) => {
          finishWrite = resolve;
        });
        stored.push(body);
      },
      isCacheable: () => true,
      cloneResponse: (response) => response,
    },
  });
  return {
    listener,
    stored,
    answerNetwork: (body: string) => {
      answerNetwork(body);
    },
    failNetwork: (error: Error) => {
      failNetwork(error);
    },
    finishWrite: () => {
      finishWrite();
    },
  };
}

const settle = () => vi.advanceTimersByTimeAsync(0);

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

describe.each([
  ['stale-while-revalidate', { url: `${APP_ORIGIN}/icon.png` }],
  ['network-first after its timeout', { url: `${APP_ORIGIN}/plans`, mode: 'navigate' }],
])('the worker during %s', (_strategy, request) => {
  it('stays alive until the late answer is stored', async () => {
    const worker = openWorker(() => Promise.resolve(CACHED));
    const { response, keepsWorkerAlive } = dispatchFetch(worker.listener, request);
    await vi.advanceTimersByTimeAsync(TIMEOUT_MS);
    await expect(response).resolves.toEqual(CACHED);
    await settle();
    expect(keepsWorkerAlive()).toBe(true);

    worker.answerNetwork('late');
    await settle();
    expect(worker.stored).toEqual([]);
    expect(keepsWorkerAlive()).toBe(true);

    worker.finishWrite();
    await settle();
    expect(worker.stored).toEqual(['late']);
    expect(keepsWorkerAlive()).toBe(false);
  });

  it('may stop once the late fetch failed', async () => {
    const worker = openWorker(() => Promise.resolve(CACHED));
    const { response, keepsWorkerAlive } = dispatchFetch(worker.listener, request);
    await vi.advanceTimersByTimeAsync(TIMEOUT_MS);
    await expect(response).resolves.toEqual(CACHED);
    expect(keepsWorkerAlive()).toBe(true);

    worker.failNetwork(new Error('offline'));
    await settle();
    expect(keepsWorkerAlive()).toBe(false);
  });
});

it('keeps the worker alive when the first look into the cache fails after the timeout', async () => {
  const findEntry = vi.fn(() => Promise.resolve<typeof CACHED | undefined>(CACHED));
  findEntry.mockRejectedValueOnce(new Error('busy'));
  const worker = openWorker(findEntry);
  const { response, keepsWorkerAlive } = dispatchFetch(worker.listener, {
    url: `${APP_ORIGIN}/plans`,
    mode: 'navigate',
  });
  await vi.advanceTimersByTimeAsync(TIMEOUT_MS);
  await expect(response).resolves.toEqual(CACHED);
  await settle();

  expect(keepsWorkerAlive()).toBe(true);
});
