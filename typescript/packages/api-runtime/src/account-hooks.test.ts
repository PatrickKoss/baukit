import { describe, expect, it, vi } from 'vitest';

import { MockFetch, createApiFetch, type ApiRuntimeOptions } from './index.js';

const UNAUTHORIZED = 401;
const create = { method: 'POST', body: 'text of account a' };

const jwt = (account: string, issued = 1) =>
  `header.${btoa(JSON.stringify({ sub: account, issued })).replace(/=+$/u, '')}.signature`;
const unauthorized = (code = 'unauthorized') =>
  Response.json(
    { error: { code, message: code, requestId: 'request', details: {} } },
    { status: UNAUTHORIZED },
  );

interface Session {
  token: string | null;
  profile: string | undefined;
}

/** A device whose hooks end the session, as `clearSession` does in an app. */
function device(start: Session, options: (session: Session) => Partial<ApiRuntimeOptions>) {
  const session = { ...start };
  const transport = new MockFetch();
  const hooks = {
    onProfileErased: vi.fn(() => undefined),
    onUnauthorizedExhausted: vi.fn(() => undefined),
    onUnauthorized: vi.fn(() => 'retry-once' as const),
  };
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: transport.fetch,
    tokenProvider: () => Promise.resolve(session.token),
    sessionSubject: () => session.profile,
    ...hooks,
    ...options(session),
  });
  return { session, transport, fetch, hooks };
}

const outcome = (request: Promise<unknown>) =>
  request.then(
    () => 'answered',
    (error: unknown) => (error as { code: string }).code,
  );

describe('a late 401 of the account that was signed in before', () => {
  it.each([undefined, 'profile-a'])(
    'does not end the session of the next one (subject %s)',
    async (profile) => {
      const { session, transport, fetch, hooks } = device({ token: jwt('a'), profile }, () => ({}));
      transport.enqueue(() => {
        session.token = jwt('b');
        return unauthorized('profile_erased');
      });

      await expect(outcome(fetch('/me'))).resolves.toBe('profile_erased');
      expect(hooks.onProfileErased).not.toHaveBeenCalled();
    },
  );

  it('asks for no recovery in the session of the next one', async () => {
    const { session, transport, fetch, hooks } = device(
      { token: jwt('a'), profile: undefined },
      () => ({}),
    );
    transport.enqueue(() => {
      session.token = jwt('b');
      return unauthorized();
    });

    await expect(outcome(fetch('/items', create))).resolves.toBe('account_changed');
    expect(hooks.onUnauthorized).not.toHaveBeenCalled();
    expect(transport.requests).toHaveLength(1);
  });

  it('does not end a session whose token call the switch interrupted', async () => {
    let interrupted = false;
    const { session, transport, fetch, hooks } = device(
      { token: jwt('a'), profile: undefined },
      (current) => ({
        tokenProvider: () => {
          const token = interrupted ? null : current.token;
          interrupted = false;
          return Promise.resolve(token);
        },
      }),
    );
    transport.enqueue(() => {
      session.token = jwt('b');
      interrupted = true;
      return unauthorized('profile_erased');
    });

    await expect(outcome(fetch('/me'))).resolves.toBe('profile_erased');
    expect(hooks.onProfileErased).not.toHaveBeenCalled();
  });

  it.each([
    ['both tokens are opaque', 'opaque-1'],
    ['the request carried no token', null],
  ])('does not end a session it cannot tell apart when %s', async (_reason, token) => {
    const { session, transport, fetch, hooks } = device({ token, profile: undefined }, () => ({}));
    transport.enqueue(() => {
      session.token = 'opaque-2';
      return unauthorized('profile_erased');
    });

    await expect(outcome(fetch('/me'))).resolves.toBe('profile_erased');
    expect(hooks.onProfileErased).not.toHaveBeenCalled();
  });

  it('does not end a session when the current token cannot be read', async () => {
    let failing = false;
    const { transport, fetch, hooks } = device({ token: jwt('a'), profile: undefined }, () => ({
      tokenProvider: () =>
        failing ? Promise.reject(new Error('offline')) : Promise.resolve(jwt('a')),
    }));
    transport.enqueue(() => {
      failing = true;
      return unauthorized('profile_erased');
    });

    await expect(outcome(fetch('/me'))).resolves.toBe('profile_erased');
    expect(hooks.onProfileErased).not.toHaveBeenCalled();
  });
});

describe('a profile_erased answer for the account that is signed in', () => {
  it.each([
    ['the same token', jwt('a'), jwt('a'), undefined],
    ['a renewed token and a subject', jwt('a'), jwt('a', 2), 'profile-a'],
    ['the same opaque token', 'opaque-1', 'opaque-1', undefined],
    ['a renewed opaque token and a subject', 'opaque-1', 'opaque-2', 'profile-a'],
    ['no token any more', jwt('a'), null, 'profile-a'],
  ])('runs its hook with %s', async (_reason, before, after, profile) => {
    const { session, transport, fetch, hooks } = device({ token: before, profile }, () => ({}));
    transport.enqueue(() => {
      session.token = after;
      return unauthorized('profile_erased');
    });

    await expect(outcome(fetch('/me'))).resolves.toBe('profile_erased');
    expect(hooks.onProfileErased).toHaveBeenCalledTimes(1);
  });
});

describe('the hook for exhausted credentials', () => {
  const renewed = (session: Session, token: string | null) => () => {
    Object.assign(session, { token, profile: undefined });
    return 'retry-once' as const;
  };

  it.each([undefined, 'profile-a'])(
    'runs when the recovery leaves no token (subject %s)',
    async (profile) => {
      const { transport, fetch, hooks } = device({ token: jwt('a'), profile }, (session) => ({
        onUnauthorized: renewed(session, null),
      }));
      transport.enqueue(unauthorized());

      await expect(outcome(fetch('/items', create))).resolves.toBe('unauthorized');
      expect(hooks.onUnauthorizedExhausted).toHaveBeenCalledTimes(1);
      expect(transport.requests).toHaveLength(1);
    },
  );

  it('runs when the renewed token is refused before the subject is known again', async () => {
    const { transport, fetch, hooks } = device(
      { token: jwt('a'), profile: 'profile-a' },
      (session) => ({ onUnauthorized: renewed(session, jwt('a', 2)) }),
    );
    transport.enqueue(unauthorized()).enqueue(unauthorized());

    await expect(outcome(fetch('/items', create))).resolves.toBe('unauthorized');
    expect(hooks.onUnauthorizedExhausted).toHaveBeenCalledTimes(1);
  });

  it('does not run when another account signs in while the replay token is fetched', async () => {
    let interrupted = false;
    const { transport, fetch, hooks } = device(
      { token: jwt('a'), profile: undefined },
      (session) => ({
        onUnauthorized: () => {
          session.token = jwt('b');
          interrupted = true;
          return 'retry-once';
        },
        tokenProvider: () => {
          const token = interrupted ? null : session.token;
          interrupted = false;
          return Promise.resolve(token);
        },
      }),
    );
    transport.enqueue(unauthorized());

    await expect(outcome(fetch('/items', create))).resolves.toBe('account_changed');
    expect(hooks.onUnauthorizedExhausted).not.toHaveBeenCalled();
  });

  it('does not run when an opaque token could belong to another account', async () => {
    const { transport, fetch, hooks } = device(
      { token: 'opaque-1', profile: undefined },
      (session) => ({
        onUnauthorized: renewed(session, 'opaque-2'),
      }),
    );
    transport.enqueue(unauthorized());

    await expect(outcome(fetch('/items', create))).resolves.toBe('unauthorized');
    expect(hooks.onUnauthorizedExhausted).not.toHaveBeenCalled();
    expect(transport.requests).toHaveLength(1);
  });
});

it('repeats no request without a token provider while the subject is unset', async () => {
  const transport = new MockFetch();
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: transport.fetch,
    sessionSubject: () => undefined,
    onUnauthorized: () => 'retry-once',
  });
  transport.enqueue(unauthorized()).enqueue(new Response('{}'));

  await expect(outcome(fetch('/items', create))).resolves.toBe('unauthorized');
  expect(transport.requests).toHaveLength(1);
});

it('ends the session of an erased profile that signs in with a cookie instead of a token', async () => {
  const { transport, fetch, hooks } = device({ token: null, profile: undefined }, () => ({}));
  transport.enqueue(unauthorized('profile_erased'));

  await expect(outcome(fetch('/me'))).resolves.toBe('profile_erased');
  expect(hooks.onProfileErased).toHaveBeenCalledTimes(1);
});
