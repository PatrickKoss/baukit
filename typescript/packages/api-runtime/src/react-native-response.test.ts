import { afterEach, describe, expect, it, vi } from 'vitest';
import { Response as PolyfillResponse } from 'whatwg-fetch';

import { createApiFetch } from './index.js';

const baseOptions = { baseUrl: 'https://api.example.test/v1', environment: 'test' } as const;

function jsonStream(text: string): ReadableStream<Uint8Array> {
  return new ReadableStream<Uint8Array>({
    start(controller) {
      controller.enqueue(new TextEncoder().encode(text));
      controller.close();
    },
  });
}

/** React Native's global `Response` is whatwg-fetch; Expo SDK 57's `expo/fetch` answers with stream bodies. */
describe('React Native whatwg-fetch Response with expo/fetch stream bodies', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('cannot carry a stream body, which is why the runtime must not re-wrap', async () => {
    await expect(new PolyfillResponse(jsonStream('{"id":1}')).text()).resolves.toBe(
      '[object ReadableStream]',
    );
  });

  it('returns a JSON response that still parses when requestTimeoutMs is set', async () => {
    // Stands in for expo/fetch's own response class, which reads its stream body.
    const transportResponse = new Response(jsonStream('{"id":1}'));
    vi.stubGlobal('Response', PolyfillResponse);
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: () => Promise.resolve(transportResponse),
      requestTimeoutMs: 1_000,
      retry: false,
    });

    const response = await apiFetch('/items/1');

    await expect(response.json()).resolves.toEqual({ id: 1 });
  });
});
