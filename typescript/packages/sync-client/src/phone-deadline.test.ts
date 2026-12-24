import { AbortController as PhoneAbortController } from 'abort-controller';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import { SyncTransport, type SyncPrebuiltRequest } from './transport.js';

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal('AbortController', PhoneAbortController);
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it('names the deadline when the request reports only an abort', async () => {
  const request: SyncPrebuiltRequest = (_input, init) =>
    new Promise((_resolve, reject) => {
      init?.signal?.addEventListener('abort', () => {
        reject(new Error('The operation was aborted.'));
      });
    });
  const pull = new SyncTransport({ request, requestTimeoutMs: 1_000 }).request('/sync/pull');
  const outcome = expect(pull).rejects.toThrow('sync request timed out after 1000 ms');

  await vi.advanceTimersByTimeAsync(1_000);

  await outcome;
});
