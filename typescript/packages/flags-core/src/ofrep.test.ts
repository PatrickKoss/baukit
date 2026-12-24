import {
  AbortController as PhoneAbortController,
  AbortSignal as PhoneAbortSignal,
} from 'abort-controller';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { createOfrepProvider, parseEvaluation } from './ofrep.js';

function answering(status: number, body: unknown): typeof fetch {
  return vi.fn<typeof fetch>(() => Promise.resolve(new Response(JSON.stringify(body), { status })));
}

describe('createOfrepProvider', () => {
  it('posts the context to the OFREP path and reads the answer', async () => {
    const fetcher = answering(200, {
      key: 'new-checkout',
      value: true,
      variant: 'on',
      reason: 'TARGETING_MATCH',
    });
    const provider = createOfrepProvider({ baseUrl: 'https://api.example.com', fetch: fetcher });
    const result = await provider.evaluate('new-checkout', false, { targetingKey: 'user-1' });
    expect(result).toEqual({
      key: 'new-checkout',
      value: true,
      variant: 'on',
      reason: 'TARGETING_MATCH',
    });
    const [url, init] = vi.mocked(fetcher).mock.calls[0] ?? [];
    expect(url).toEqual(new URL('https://api.example.com/ofrep/v1/evaluate/flags/new-checkout'));
    expect(init?.body).toBe(JSON.stringify({ context: { targetingKey: 'user-1' } }));
  });

  it('returns the default when the server is unreachable', async () => {
    const fetcher = vi.fn<typeof fetch>(() => Promise.reject(new TypeError('offline')));
    const provider = createOfrepProvider({ baseUrl: 'https://api.example.com/', fetch: fetcher });
    await expect(provider.evaluate('kill-switch', true)).resolves.toEqual({
      key: 'kill-switch',
      value: true,
      reason: 'ERROR',
      errorCode: 'PROVIDER_NOT_READY',
    });
  });

  it('reads the error code of a failed evaluation', async () => {
    const provider = createOfrepProvider({
      baseUrl: 'https://api.example.com',
      fetch: answering(404, { key: 'x', errorCode: 'FLAG_NOT_FOUND' }),
    });
    const result = await provider.evaluate('x', 3);
    expect(result).toMatchObject({ value: 3, reason: 'ERROR', errorCode: 'FLAG_NOT_FOUND' });
  });

  it('collects every flag of a bulk evaluation and skips malformed entries', async () => {
    const provider = createOfrepProvider({
      baseUrl: 'https://api.example.com',
      fetch: answering(200, {
        flags: [{ key: 'a', value: 1 }, { key: 'b' }, { value: true }, { key: 'c', value: 'x' }],
      }),
    });
    await expect(provider.evaluateAll()).resolves.toEqual({ a: 1, c: 'x' });
  });

  it('reports a failed bulk evaluation as undefined', async () => {
    const provider = createOfrepProvider({
      baseUrl: 'https://api.example.com',
      fetch: answering(500, {}),
    });
    await expect(provider.evaluateAll()).resolves.toBeUndefined();
  });
});

describe('parseEvaluation', () => {
  it('rejects a value of another type than the default', () => {
    expect(parseEvaluation('k', 'text', { value: 1, reason: 'STATIC' })).toMatchObject({
      value: 'text',
      errorCode: 'TYPE_MISMATCH',
    });
  });

  it('treats a body that is not an object as a parse error', () => {
    expect(parseEvaluation('k', false, '<html>')).toMatchObject({ errorCode: 'PARSE_ERROR' });
  });

  it('maps an unknown reason to UNKNOWN', () => {
    expect(parseEvaluation('k', false, { value: true, reason: 'NEW' })).toEqual({
      key: 'k',
      value: true,
      reason: 'UNKNOWN',
    });
  });
});

describe('the time limit without AbortSignal.timeout', () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  function onAPhone() {
    vi.useFakeTimers();
    vi.stubGlobal('AbortController', PhoneAbortController);
    vi.stubGlobal('AbortSignal', PhoneAbortSignal);
  }

  it('reads the answer and leaves no timer', async () => {
    onAPhone();
    const provider = createOfrepProvider({
      baseUrl: 'https://api.example.com',
      fetch: answering(200, { flags: [{ key: 'a', value: 1 }] }),
    });
    await expect(provider.evaluateAll()).resolves.toEqual({ a: 1 });
    expect(vi.getTimerCount()).toBe(0);
  });

  it.each([
    ['the server does not answer', (hangs: Promise<never>) => hangs],
    [
      'the body stalls',
      (hangs: Promise<never>) =>
        Promise.resolve(Object.assign(new Response('{}'), { json: () => hangs })),
    ],
  ])('returns the default when %s', async (_case, answer) => {
    onAPhone();
    const provider = createOfrepProvider({
      baseUrl: 'https://api.example.com',
      timeoutMs: 500,
      fetch: (_input, init) =>
        answer(
          new Promise((_resolve, reject) => {
            init?.signal?.addEventListener('abort', () => {
              reject(new Error('The operation was aborted.'));
            });
          }),
        ),
    });
    const evaluation = provider.evaluate('kill-switch', true);
    await vi.advanceTimersByTimeAsync(500);
    await expect(evaluation).resolves.toMatchObject({ value: true, reason: 'ERROR' });
  });
});
