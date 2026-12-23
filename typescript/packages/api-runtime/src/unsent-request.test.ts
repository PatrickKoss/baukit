import { CodedError } from '@baukit/type-guards';
import { describe, expect, it, vi } from 'vitest';

import {
  IDEMPOTENCY_KEY_HEADER,
  MockFetch,
  NetworkError,
  createApiFetch,
  type AccountBoundApiRuntimeOptions,
} from './index.js';

const TOKEN = 'token-1';
const NOT_RENEWED = 'API credentials could not be renewed';
const NOT_PREPARED = 'API network request failed';
const KEYED_POST = { method: 'POST', body: '{}', headers: { [IDEMPOTENCY_KEY_HEADER]: 'key-1' } };

function device(options: Partial<AccountBoundApiRuntimeOptions>) {
  const transport = new MockFetch();
  const sleep = vi.fn(() => Promise.resolve());
  const onUnauthorizedExhausted = vi.fn();
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: transport.fetch,
    tokenProvider: () => Promise.resolve(TOKEN),
    onUnauthorizedExhausted,
    sessionSubject: () => 'profile-a',
    retry: { sleep, methods: ['GET', 'POST'] },
    cooldown: { networkFailureThreshold: 1 },
    ...options,
  });
  const refuse = () => transport.enqueue(new Response(null, { status: 401 }));
  return { fetch, onUnauthorizedExhausted, refuse, sleep, transport };
}

/** Works until `break` is called and again after `repair`. */
function breakable(cause: Error) {
  let isBroken = false;
  return {
    break: () => {
      isBroken = true;
    },
    repair: () => {
      isBroken = false;
    },
    check: () => {
      if (isBroken) throw cause;
    },
  };
}

describe('a token provider that rejects before the request is sent', () => {
  it.each([
    ['answers 503', new Error('503')],
    ['is given up on after a time limit', new DOMException('too slow', 'AbortError')],
    ['is called through an API runtime of its own', new NetworkError('offline', 'request-2', null)],
  ])('says that the token is missing when the sign-in service %s', async (_what, cause) => {
    const { fetch } = device({
      tokenProvider: () => Promise.reject(cause),
      requestIdFactory: () => 'request-1',
    });

    const failure: unknown = await fetch('/items').catch((error: unknown) => error);
    expect(failure).toBeInstanceOf(NetworkError);
    expect(failure).toMatchObject({
      message: NOT_RENEWED,
      requestId: 'request-1',
      aborted: false,
      cause,
    });
  });

  it.each([
    ['a read', {}],
    ['a keyed POST that may be retried', KEYED_POST],
  ])('neither repeats %s nor counts against the API', async (_what, init) => {
    const service = breakable(new Error('503'));
    const tokenProvider = vi.fn(() => {
      service.check();
      return Promise.resolve(TOKEN);
    });
    const { fetch, sleep, transport } = device({ tokenProvider });
    service.break();

    await expect(fetch('/items', init)).rejects.toThrow(NOT_RENEWED);
    expect(tokenProvider).toHaveBeenCalledOnce();
    expect(sleep).not.toHaveBeenCalled();
    expect(transport.requests).toHaveLength(0);

    service.repair();
    transport.enqueue(new Response('{}'));
    await expect(fetch('/items', init)).resolves.toHaveProperty('ok', true);
  });

  it('passes on that the account changed', async () => {
    const cause = new CodedError('account_changed');
    const { fetch } = device({ tokenProvider: () => Promise.reject(cause) });

    await expect(fetch('/items')).rejects.toBe(cause);
  });

  it('leaves an aborted request aborted', async () => {
    const controller = new AbortController();
    const { fetch } = device({
      tokenProvider: () => {
        controller.abort(new Error('left the screen'));
        return Promise.reject(new Error('503'));
      },
    });

    await expect(fetch('/items', { signal: controller.signal })).rejects.toMatchObject({
      name: 'NetworkError',
      aborted: true,
    });
  });
});

const traceCause = new Error('no trace');
const requestCause = new TypeError('no request');

describe.each([
  [
    'trace provider',
    traceCause,
    (check: () => void): Partial<AccountBoundApiRuntimeOptions> => ({
      traceparentProvider: () => {
        check();
        return null;
      },
    }),
  ],
  [
    'Request constructor',
    requestCause,
    (check: () => void): Partial<AccountBoundApiRuntimeOptions> => ({
      requestConstructor: class extends Request {
        constructor(input: RequestInfo | URL, init?: RequestInit) {
          check();
          super(input, init);
        }
      },
    }),
  ],
])('a %s that fails', (_what, cause, optionsWith) => {
  it('gives its own error before the request is sent', async () => {
    const part = breakable(cause);
    const { fetch, transport } = device(optionsWith(part.check));
    part.break();

    await expect(fetch('/items')).rejects.toMatchObject({ message: NOT_PREPARED, cause });
    expect(transport.requests).toHaveLength(0);
  });

  it.each([
    ['a read', {}],
    ['a keyed POST that may be retried', KEYED_POST],
  ])('gives the same error for the replay of %s, which counts for nothing', async (_kind, init) => {
    const part = breakable(cause);
    const { fetch, onUnauthorizedExhausted, refuse, sleep, transport } = device({
      ...optionsWith(part.check),
      onUnauthorized: () => {
        part.break();
        return 'retry-once';
      },
    });
    refuse();

    await expect(fetch('/items', init)).rejects.toMatchObject({ message: NOT_PREPARED, cause });
    expect(transport.requests).toHaveLength(1);
    expect(sleep).not.toHaveBeenCalled();
    expect(onUnauthorizedExhausted).not.toHaveBeenCalled();

    part.repair();
    transport.enqueue(new Response('{}'));
    await expect(fetch('/items', init)).resolves.toHaveProperty('ok', true);
  });
});
