import { describe, expect, it, vi } from 'vitest';

import { HttpError, MockFetch, createApiFetch, type ApiRuntimeOptions } from './index.js';

const UNAUTHORIZED = 401;
const UNAVAILABLE = 503;
const create = { method: 'POST', body: 'text of account a' };
const accountChanged = expect.objectContaining({ code: 'account_changed' }) as Error;

const jwt = (account: string, issued: number) =>
  `header.${btoa(JSON.stringify({ sub: account, issued })).replace(/=+$/u, '')}.signature`;
const status = (code: number) => new Response(null, { status: code });

interface Session {
  token: string | null;
  profile: string | undefined;
}

/** A device whose profile is confirmed later than its token, as an app does with `/me`. */
function device(
  profile: string | undefined,
  options: (session: Session) => Partial<ApiRuntimeOptions>,
) {
  const session: Session = { token: jwt('a', 1), profile };
  const transport = new MockFetch();
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: transport.fetch,
    tokenProvider: () => Promise.resolve(session.token),
    sessionSubject: () => session.profile,
    ...options(session),
  });
  const tokens = () => transport.requests.map((request) => request.headers.get('authorization'));
  return { session, transport, fetch, tokens };
}

/** Another token arrives, and the profile is unset until the app has confirmed it again. */
function renewed(session: Session, token: string | null) {
  session.token = token;
  session.profile = undefined;
}

describe('a request while the subject is unset', () => {
  it('is sent when the token was renewed before the first send', async () => {
    const { transport, fetch, tokens } = device('profile-a', (session) => ({
      tokenProvider: async () => {
        await Promise.resolve();
        renewed(session, jwt('a', 2));
        return session.token;
      },
    }));
    transport.enqueue(new Response('{}'));

    await expect(fetch('/items', create)).resolves.toBeInstanceOf(Response);
    expect(tokens()).toEqual([`Bearer ${jwt('a', 2)}`]);
  });

  it.each(['profile-a', undefined])(
    'is repeated after a 401 with the renewed token of the same account (%s)',
    async (profile) => {
      const { transport, fetch, tokens } = device(profile, (session) => ({
        onUnauthorized: () => {
          renewed(session, jwt('a', 2));
          return 'retry-once';
        },
      }));
      transport.enqueue(status(UNAUTHORIZED)).enqueue(new Response('{}'));

      await expect(fetch('/items', create)).resolves.toBeInstanceOf(Response);
      expect(tokens()).toEqual([`Bearer ${jwt('a', 1)}`, `Bearer ${jwt('a', 2)}`]);
    },
  );

  it.each(['profile-a', undefined])(
    'is not repeated with the token of another account (%s)',
    async (profile) => {
      const { transport, fetch, tokens } = device(profile, (session) => ({
        onUnauthorized: () => {
          renewed(session, jwt('b', 1));
          return 'retry-once';
        },
      }));
      transport.enqueue(status(UNAUTHORIZED)).enqueue(new Response('{}'));

      const error: unknown = await fetch('/items', create).catch((cause: unknown) => cause);

      expect(error).toEqual(accountChanged);
      expect(error).toHaveProperty('cause', expect.any(HttpError));
      expect(tokens()).toEqual([`Bearer ${jwt('a', 1)}`]);
    },
  );

  it('is not repeated with the token of another account that is confirmed by then', async () => {
    const { transport, fetch, tokens } = device(undefined, (session) => ({
      onUnauthorized: () => {
        Object.assign(session, { token: jwt('b', 1), profile: 'profile-b' });
        return 'retry-once';
      },
    }));
    transport.enqueue(status(UNAUTHORIZED)).enqueue(new Response('{}'));

    await expect(fetch('/items', create)).rejects.toEqual(accountChanged);
    expect(tokens()).toEqual([`Bearer ${jwt('a', 1)}`]);
  });

  it.each([
    ['the new token names no account', jwt('a', 1), 'opaque'],
    ['the old token names no account', 'opaque', jwt('a', 2)],
    ['there is no new token', jwt('a', 1), null],
  ])('keeps the 401 when %s', async (_reason, before, after) => {
    const { session, transport, fetch, tokens } = device('profile-a', (current) => ({
      onUnauthorized: () => {
        renewed(current, after);
        return 'retry-once';
      },
    }));
    session.token = before;
    transport.enqueue(status(UNAUTHORIZED)).enqueue(new Response('{}'));

    await expect(fetch('/items', create)).rejects.toMatchObject({
      name: 'HttpError',
      status: UNAUTHORIZED,
    });
    expect(tokens()).toEqual([`Bearer ${before}`]);
  });

  it('keeps the 401 when the recovery ended the session', async () => {
    const { transport, fetch } = device('profile-a', (session) => ({
      onUnauthorized: () => {
        renewed(session, null);
        return 'handled';
      },
    }));
    transport.enqueue(status(UNAUTHORIZED));

    await expect(fetch('/items', create)).rejects.toMatchObject({
      name: 'HttpError',
      status: UNAUTHORIZED,
    });
  });

  it.each([
    ['unset', 'profile-a', undefined],
    ['set', undefined, 'profile-a'],
  ])('is recovered with an unchanged token when the subject was %s', async (_, start, later) => {
    const onUnauthorized = vi.fn(() => 'retry-once' as const);
    const { session, transport, fetch } = device(start, () => ({ onUnauthorized }));
    transport
      .enqueue(() => {
        session.profile = later;
        return status(UNAUTHORIZED);
      })
      .enqueue(new Response('{}'));

    await expect(fetch('/items', create)).resolves.toBeInstanceOf(Response);
    expect(onUnauthorized).toHaveBeenCalledTimes(1);
  });

  it('keeps a 401 and runs no hook when opaque tokens and an unset subject tell nothing', async () => {
    const onUnauthorized = vi.fn(() => 'retry-once' as const);
    const { session, transport, fetch } = device('profile-a', () => ({ onUnauthorized }));
    session.token = 'opaque-1';
    transport.enqueue(() => {
      renewed(session, 'opaque-2');
      return status(UNAUTHORIZED);
    });

    await expect(fetch('/items', create)).rejects.toMatchObject({
      name: 'HttpError',
      status: UNAUTHORIZED,
    });
    expect(onUnauthorized).not.toHaveBeenCalled();
  });

  it('is sent and retried when the subject is set after its start', async () => {
    const { transport, fetch, tokens } = device(undefined, (session) => ({
      retry: {
        sleep: () => {
          session.profile = 'profile-a';
          return Promise.resolve();
        },
      },
    }));
    transport.enqueue(status(UNAVAILABLE)).enqueue(new Response('{}'));

    await expect(fetch('/items')).resolves.toBeInstanceOf(Response);
    expect(tokens()).toEqual([`Bearer ${jwt('a', 1)}`, `Bearer ${jwt('a', 1)}`]);
  });
});
