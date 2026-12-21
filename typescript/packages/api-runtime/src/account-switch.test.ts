import { hasErrorCode } from '@baukit/type-guards';
import { describe, expect, it, vi } from 'vitest';

import { ApiError, MockFetch, createApiFetch, type ApiRuntimeOptions } from './index.js';

const UNAUTHORIZED = 401;
const UNAVAILABLE = 503;

function unauthorized(code = 'unauthorized'): Response {
  return Response.json(
    { error: { code, message: code, requestId: 'request', details: {} } },
    { status: UNAUTHORIZED },
  );
}

/** One device whose account changes when the test says so. */
function device(options: Partial<ApiRuntimeOptions> = {}) {
  let account = 'account-a';
  let issued = 1;
  const transport = new MockFetch();
  const token = () => `${account}.${String(issued)}`;
  const switchTo = (next: string) => {
    account = next;
    issued += 1;
  };
  const refresh = vi.fn(() => {
    issued += 1;
    return 'retry-once' as const;
  });
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: transport.fetch,
    tokenProvider: () => Promise.resolve(token()),
    sessionSubject: () => account,
    onUnauthorized: refresh,
    ...options,
  });
  const tokens = () => transport.requests.map((request) => request.headers.get('authorization'));
  return { transport, fetch, refresh, switchTo, token, tokens };
}

const jwt = (account: string) =>
  `header.${btoa(JSON.stringify({ sub: account })).replace(/=+$/u, '')}.signature`;
const create = { method: 'POST', body: 'text of account a' };
const accountChanged = expect.objectContaining({ code: 'account_changed' }) as Error;

describe('a request that started for one account', () => {
  it('is not repeated with the token of the account that is signed in after a 401', async () => {
    const { transport, fetch, switchTo, tokens } = device({
      onUnauthorized: () => {
        switchTo('account-b');
        return 'retry-once';
      },
    });
    transport.enqueue(unauthorized()).enqueue(new Response('{}'));

    const error: unknown = await fetch('/items', create).catch((cause: unknown) => cause);

    expect(tokens()).toEqual(['Bearer account-a.1']);
    expect(hasErrorCode(error, 'account_changed')).toBe(true);
    expect(error).toHaveProperty('cause', expect.any(ApiError));
  });

  it('asks for no recovery when the account changed before the 401 arrived', async () => {
    const { transport, fetch, switchTo, refresh, tokens } = device();
    transport.enqueue(() => {
      switchTo('account-b');
      return unauthorized();
    });

    await expect(fetch('/items', create)).rejects.toEqual(accountChanged);
    expect(refresh).not.toHaveBeenCalled();
    expect(tokens()).toEqual(['Bearer account-a.1']);
  });

  it('names the account change when the recovery has no token for it', async () => {
    const { transport, fetch, switchTo } = device({
      onUnauthorized: () => {
        switchTo('account-b');
        return 'handled';
      },
    });
    transport.enqueue(unauthorized());

    await expect(fetch('/items', create)).rejects.toEqual(accountChanged);
  });

  it('is not sent when the account changes while its first token is fetched', async () => {
    const test = device({
      tokenProvider: async () => {
        await Promise.resolve();
        test.switchTo('account-b');
        return test.token();
      },
    });

    await expect(test.fetch('/items', create)).rejects.toEqual(accountChanged);
    expect(test.transport.requests).toEqual([]);
  });

  it('is not sent when the account changes while its trace context is fetched', async () => {
    const test = device({
      traceparentProvider: async () => {
        await Promise.resolve();
        test.switchTo('account-b');
        return null;
      },
    });

    await expect(test.fetch('/items', create)).rejects.toEqual(accountChanged);
    expect(test.transport.requests).toEqual([]);
  });

  it('is not repeated when the account changes while the replay token is fetched', async () => {
    let asked = 0;
    const test = device({
      tokenProvider: async () => {
        asked += 1;
        await Promise.resolve();
        if (asked > 1) test.switchTo('account-b');
        return test.token();
      },
    });
    test.transport.enqueue(unauthorized()).enqueue(new Response('{}'));

    await expect(test.fetch('/items', create)).rejects.toEqual(accountChanged);
    expect(test.tokens()).toEqual(['Bearer account-a.1']);
  });

  it('is not retried after a backoff in which the account changed', async () => {
    const test = device({
      retry: {
        sleep: () => {
          test.switchTo('account-b');
          return Promise.resolve();
        },
      },
    });
    test.transport.enqueue(new Response(null, { status: UNAVAILABLE })).enqueue(new Response('{}'));

    await expect(test.fetch('/items')).rejects.toEqual(accountChanged);
    expect(test.tokens()).toEqual(['Bearer account-a.1']);
  });

  it('is repeated for its own account when that account signed in again', async () => {
    const test = device({
      onUnauthorized: () => {
        test.switchTo('account-b');
        test.switchTo('account-a');
        return 'retry-once';
      },
    });
    test.transport.enqueue(unauthorized()).enqueue(new Response('{}'));

    await expect(test.fetch('/items', create)).resolves.toBeInstanceOf(Response);
    expect(test.tokens()).toEqual(['Bearer account-a.1', 'Bearer account-a.3']);
  });

  it('is repeated once with the refreshed token of the same account', async () => {
    const { transport, fetch, tokens } = device();
    transport.enqueue(unauthorized()).enqueue(new Response('{}'));

    await expect(fetch('/items', create)).resolves.toBeInstanceOf(Response);
    expect(tokens()).toEqual(['Bearer account-a.1', 'Bearer account-a.2']);
    await expect(transport.request(1).text()).resolves.toBe(create.body);
  });

  it('is not repeated with the token of another account while the subject lags behind it', async () => {
    const { transport, fetch, tokens } = device({
      sessionSubject: () => 'profile-a',
      tokenProvider: () => Promise.resolve(jwt(tokens().length === 0 ? 'a' : 'b')),
    });
    transport.enqueue(unauthorized()).enqueue(new Response('{}'));

    await expect(fetch('/items', create)).rejects.toEqual(accountChanged);
    expect(tokens()).toEqual([`Bearer ${jwt('a')}`]);
  });

  it('is not repeated with a token when it was sent without one, because the subject can lag', async () => {
    const { transport, fetch, tokens } = device({
      sessionSubject: () => 'profile-a',
      tokenProvider: () => Promise.resolve(tokens().length === 0 ? null : jwt('b')),
    });
    transport.enqueue(unauthorized()).enqueue(new Response('{}'));

    await expect(fetch('/items', create)).rejects.toHaveProperty('status', UNAUTHORIZED);
    expect(tokens()).toEqual([null]);
  });

  it('is sent without a check to a URL outside the API, which gets no token', async () => {
    const test = device({
      traceparentProvider: () => {
        test.switchTo('account-b');
        return null;
      },
    });
    test.transport.enqueue(new Response('{}'));

    await expect(test.fetch('https://other.example/x')).resolves.toBeInstanceOf(Response);
    expect(test.tokens()).toEqual([null]);
  });
});
