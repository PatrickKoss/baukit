import { CodedError } from '@baukit/type-guards';
import { describe, expect, it, vi } from 'vitest';

import {
  IDEMPOTENCY_KEY_HEADER,
  MockFetch,
  NetworkError,
  createApiFetch,
  type ApiRuntimeOptions,
} from './index.js';

const UNAUTHORIZED = 401;
const TOKEN = 'token-1';

class SignInServiceError extends Error {
  constructor(readonly status?: number) {
    super('the sign-in service did not renew the token');
  }
}

function device(options: Partial<ApiRuntimeOptions> = {}) {
  const transport = new MockFetch();
  const sleep = vi.fn(() => Promise.resolve());
  const onUnauthorizedExhausted = vi.fn();
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: transport.fetch,
    tokenProvider: () => Promise.resolve(TOKEN),
    onUnauthorizedExhausted,
    retry: { sleep, methods: ['GET', 'PUT', 'POST'] },
    ...options,
  });
  const refuse = () => transport.enqueue(new Response(null, { status: UNAUTHORIZED }));
  const failureOf = (path: string, init?: RequestInit): Promise<unknown> =>
    fetch(path, init).then(
      () => 'answered',
      (error: unknown) => error,
    );
  return { failureOf, fetch, onUnauthorizedExhausted, refuse, sleep, transport };
}

const rejectWith = (cause: Error) => () => Promise.reject(cause);

describe('a 401 whose token could not be renewed', () => {
  it.each([
    ['answers 503', new SignInServiceError(503)],
    ['answers 429', new SignInServiceError(429)],
    ['does not answer', new TypeError('fetch failed')],
    ['is given up on after a time limit', new DOMException('too slow', 'AbortError')],
  ])('is a network failure with its cause when the sign-in service %s', async (_what, cause) => {
    const { failureOf, onUnauthorizedExhausted, refuse, transport } = device({
      onUnauthorized: rejectWith(cause),
    });
    refuse();

    const failure = await failureOf('/items');
    expect(failure).toBeInstanceOf(NetworkError);
    expect(failure).toMatchObject({ aborted: false, cause });
    expect(failure).toHaveProperty('requestId', transport.requests[0]?.headers.get('x-request-id'));
    expect(onUnauthorizedExhausted).not.toHaveBeenCalled();
  });

  it('is a network failure when the hook throws before it returns a promise', async () => {
    const cause = new SignInServiceError(503);
    const { failureOf, refuse } = device({
      onUnauthorized: () => {
        throw cause;
      },
    });
    refuse();

    await expect(failureOf('/items')).resolves.toMatchObject({ name: 'NetworkError', cause });
  });

  it('is a network failure when the token cannot be read either', async () => {
    const cause = new SignInServiceError(503);
    let expired = false;
    const { failureOf, transport } = device({
      sessionSubject: () => 'profile-a',
      tokenProvider: () => (expired ? Promise.reject(cause) : Promise.resolve(TOKEN)),
      onUnauthorized: rejectWith(cause),
    });
    transport.enqueue(() => {
      expired = true;
      return new Response(null, { status: UNAUTHORIZED });
    });

    await expect(failureOf('/items')).resolves.toMatchObject({ name: 'NetworkError', cause });
  });

  it('is a network failure for a session with cookies instead of a token', async () => {
    const cause = new SignInServiceError(503);
    const { failureOf, refuse } = device({
      tokenProvider: () => Promise.resolve(null),
      onUnauthorized: rejectWith(cause),
    });
    refuse();

    await expect(failureOf('/items')).resolves.toMatchObject({ name: 'NetworkError', cause });
  });

  it.each([
    ['a read', { method: 'GET' }],
    ['a PUT that may be retried', { method: 'PUT', body: '{}' }],
    [
      'a keyed POST that may be retried',
      { method: 'POST', body: '{}', headers: { [IDEMPOTENCY_KEY_HEADER]: 'key-1' } },
    ],
  ])('sends %s only once', async (_what, init) => {
    const { failureOf, refuse, sleep, transport } = device({
      onUnauthorized: rejectWith(new SignInServiceError(503)),
    });
    refuse();

    await expect(failureOf('/items', init)).resolves.toBeInstanceOf(NetworkError);
    expect(transport.requests).toHaveLength(1);
    expect(sleep).not.toHaveBeenCalled();
  });

  it('does not count against the API, which answered', async () => {
    const { failureOf, fetch, refuse, transport } = device({
      onUnauthorized: rejectWith(new SignInServiceError(503)),
      cooldown: { networkFailureThreshold: 1 },
    });
    refuse();
    await failureOf('/items');
    transport.enqueue(new Response('{}'));

    await expect(fetch('/items')).resolves.toHaveProperty('ok', true);
  });
});

describe('a 401 stays the answer', () => {
  it('when the server refuses the renewed token', async () => {
    const { failureOf, onUnauthorizedExhausted, refuse } = device({
      onUnauthorized: () => 'retry-once',
    });
    refuse();
    refuse();

    await expect(failureOf('/items')).resolves.toMatchObject({ status: UNAUTHORIZED });
    expect(onUnauthorizedExhausted).toHaveBeenCalledOnce();
  });

  it('when the session ended', async () => {
    const { failureOf, refuse } = device({ onUnauthorized: () => 'handled' });
    refuse();

    await expect(failureOf('/items')).resolves.toMatchObject({ status: UNAUTHORIZED });
  });

  it.each([undefined, () => undefined])(
    'when the hook throws after the session ended (sessionSubject %s)',
    async (sessionSubject) => {
      let token: string | null = TOKEN;
      const { failureOf, refuse } = device({
        ...(sessionSubject === undefined ? {} : { sessionSubject }),
        tokenProvider: () => Promise.resolve(token),
        onUnauthorized: () => {
          token = null;
          return Promise.reject(new Error('the ended session could not be deleted'));
        },
      });
      refuse();

      await expect(failureOf('/items')).resolves.toMatchObject({ status: UNAUTHORIZED });
    },
  );

  it('when only the token says that another account signed in', async () => {
    const jwt = (sub: string) =>
      `header.${btoa(JSON.stringify({ sub })).replace(/=+$/u, '')}.signature`;
    let token = jwt('account-a');
    const { failureOf, refuse } = device({
      sessionSubject: () => undefined,
      tokenProvider: () => Promise.resolve(token),
      onUnauthorized: () => {
        token = jwt('account-b');
        return Promise.reject(new SignInServiceError(503));
      },
    });
    refuse();

    await expect(failureOf('/items')).resolves.toMatchObject({ status: UNAUTHORIZED });
  });

  it('when the hook reports another account and the runtime knows no subject', async () => {
    const { failureOf, refuse } = device({
      onUnauthorized: rejectWith(new CodedError('account_changed')),
    });
    refuse();

    await expect(failureOf('/items')).resolves.toMatchObject({ status: UNAUTHORIZED });
  });
});

describe('a hook that throws after something else ended the request', () => {
  it('leaves an aborted request aborted', async () => {
    const controller = new AbortController();
    const { failureOf, refuse } = device({
      onUnauthorized: () => {
        controller.abort(new Error('left the screen'));
        return Promise.reject(new SignInServiceError(503));
      },
    });
    refuse();

    await expect(failureOf('/items', { signal: controller.signal })).resolves.toMatchObject({
      name: 'NetworkError',
      aborted: true,
    });
  });

  it('says that the account changed', async () => {
    let profile = 'profile-a';
    const { failureOf, refuse } = device({
      sessionSubject: () => profile,
      onUnauthorized: () => {
        profile = 'profile-b';
        return Promise.reject(new SignInServiceError(503));
      },
    });
    refuse();

    await expect(failureOf('/items')).resolves.toMatchObject({ code: 'account_changed' });
  });
});
