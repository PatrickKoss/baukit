import { describe, expect, it, vi } from 'vitest';

import { MockFetch, createApiFetch, type ApiRuntimeOptions } from './index.js';

const UNAUTHORIZED = 401;
const UNAVAILABLE = 503;
const create = { method: 'POST', body: 'text of account a' };

const jwt = (account: string, issued: number) =>
  `header.${btoa(JSON.stringify({ sub: account, issued })).replace(/=+$/u, '')}.signature`;
const bearer = (token: string) => `Bearer ${token}`;
const answer = (code: string) =>
  Response.json(
    { error: { code, message: code, requestId: 'request', details: {} } },
    { status: UNAUTHORIZED },
  );

/**
 * A device whose token provider renews a token that has entered its renewal window. The profile is
 * unset in the tick of the renewal and stays unset until `/me` confirms it.
 */
function device(options: { readonly rejected?: boolean } & Partial<ApiRuntimeOptions> = {}) {
  const { rejected = false, ...overrides } = options;
  let issued = 1;
  let token: string | null = jwt('a', issued);
  let profile: string | undefined = 'profile-a';
  let inWindow = false;
  const renew = () => {
    issued += 1;
    token = rejected ? null : jwt('a', issued);
    profile = undefined;
    inWindow = false;
  };
  const transport = new MockFetch();
  const hooks = {
    onUnauthorized: vi.fn(() => {
      renew();
      return 'retry-once' as const;
    }),
    onProfileErased: vi.fn(() => undefined),
    onUnauthorizedExhausted: vi.fn(() => undefined),
  };
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: transport.fetch,
    tokenProvider: () => {
      if (inWindow && token !== null) renew();
      return Promise.resolve(token);
    },
    sessionSubject: () => profile,
    ...hooks,
    ...overrides,
  });
  return {
    fetch,
    hooks,
    transport,
    renew,
    enterRenewalWindow: () => {
      inWindow = true;
    },
    session: (next: { readonly token: string | null; readonly profile: string | undefined }) => {
      ({ token, profile } = next);
    },
    tokens: () => transport.requests.map((request) => request.headers.get('authorization')),
  };
}

describe('a 401 of an account whose token was renewed meanwhile', () => {
  it('is recovered when the token enters its renewal window before the 401', async () => {
    const { fetch, transport, hooks, enterRenewalWindow, tokens } = device();
    transport
      .enqueue(() => {
        enterRenewalWindow();
        return new Response(null, { status: UNAUTHORIZED });
      })
      .enqueue(new Response('{}'));

    await expect(fetch('/items', create)).resolves.toBeInstanceOf(Response);
    expect(tokens()).toEqual([bearer(jwt('a', 1)), bearer(jwt('a', 2))]);
    expect(hooks.onUnauthorized).not.toHaveBeenCalled();
  });

  it('is recovered when the token enters its renewal window during the wait after a 503', async () => {
    const { fetch, transport, hooks, enterRenewalWindow, tokens } = device({
      retry: {
        sleep: () => {
          enterRenewalWindow();
          return Promise.resolve();
        },
      },
    });
    transport
      .enqueue(new Response(null, { status: UNAVAILABLE }))
      .enqueue(new Response(null, { status: UNAUTHORIZED }))
      .enqueue(new Response('{}'));

    await expect(fetch('/items')).resolves.toBeInstanceOf(Response);
    expect(tokens()).toEqual([bearer(jwt('a', 1)), bearer(jwt('a', 1)), bearer(jwt('a', 2))]);
    expect(hooks.onUnauthorized).not.toHaveBeenCalled();
  });

  it('is recovered when it arrives before the profile is confirmed again', async () => {
    const { fetch, transport, renew } = device();
    transport
      .enqueue(() => {
        renew();
        return new Response(null, { status: UNAUTHORIZED });
      })
      .enqueue(new Response('{}'));

    await expect(fetch('/items', create)).resolves.toBeInstanceOf(Response);
  });
});

describe('a renewed token that the check after a 401 returns', () => {
  const refuseInWindow = ({ transport, enterRenewalWindow }: ReturnType<typeof device>) =>
    transport.enqueue(() => {
      enterRenewalWindow();
      return new Response(null, { status: UNAUTHORIZED });
    });

  it('reports exhausted credentials when the server refuses it too', async () => {
    const renewing = device();
    refuseInWindow(renewing).enqueue(new Response(null, { status: UNAUTHORIZED }));

    await expect(renewing.fetch('/items')).rejects.toMatchObject({ status: UNAUTHORIZED });
    expect(renewing.transport.requests).toHaveLength(2);
    expect(renewing.hooks.onUnauthorized).not.toHaveBeenCalled();
    expect(renewing.hooks.onUnauthorizedExhausted).toHaveBeenCalledTimes(1);
  });

  it('leaves an app that ignores that hook its recovery on the next request', async () => {
    const renewing = device({ onUnauthorizedExhausted: () => undefined });
    refuseInWindow(renewing)
      .enqueue(new Response(null, { status: UNAUTHORIZED }))
      .enqueue(new Response(null, { status: UNAUTHORIZED }))
      .enqueue(new Response('{}'));

    await expect(renewing.fetch('/items')).rejects.toMatchObject({ status: UNAUTHORIZED });
    await expect(renewing.fetch('/items')).resolves.toBeInstanceOf(Response);
    expect(renewing.hooks.onUnauthorized).toHaveBeenCalledTimes(1);
  });

  it('asks for the recovery when the body cannot be sent again', async () => {
    class NonCloneableRequest extends Request {
      public override clone(): Request {
        throw new TypeError('body cannot be cloned');
      }
    }
    const renewing = device({ requestConstructor: NonCloneableRequest });
    refuseInWindow(renewing);

    await expect(renewing.fetch('/items', create)).rejects.toMatchObject({ status: UNAUTHORIZED });
    expect(renewing.hooks.onUnauthorized).toHaveBeenCalledExactlyOnceWith(
      expect.objectContaining({ canRetry: false }),
    );
  });

  it('does not go out after another account was confirmed', async () => {
    let checks = 0;
    const renewing = device({
      tokenProvider: () => {
        checks += 1;
        if (checks === 2) renewing.session({ token: jwt('b', 1), profile: 'profile-b' });
        return Promise.resolve(jwt('a', checks));
      },
    });
    renewing.transport.enqueue(new Response(null, { status: UNAUTHORIZED }));

    await expect(renewing.fetch('/items', create)).rejects.toMatchObject({
      code: 'account_changed',
    });
    expect(renewing.transport.requests).toHaveLength(1);
  });
});

describe('a profile_erased answer', () => {
  it('runs its hook when the token was renewed by the check after the 401', async () => {
    const { fetch, transport, hooks, enterRenewalWindow } = device();
    transport.enqueue(() => {
      enterRenewalWindow();
      return answer('profile_erased');
    });

    await expect(fetch('/items')).rejects.toMatchObject({ code: 'profile_erased' });
    expect(hooks.onProfileErased).toHaveBeenCalledExactlyOnceWith(
      expect.objectContaining({ subject: 'profile-a' }),
    );
  });

  it('runs its hook when the refresh is rejected and nobody is signed in any more', async () => {
    const { fetch, transport, hooks, enterRenewalWindow } = device({ rejected: true });
    transport.enqueue(() => {
      enterRenewalWindow();
      return answer('profile_erased');
    });

    await expect(fetch('/items')).rejects.toMatchObject({ code: 'profile_erased' });
    expect(hooks.onProfileErased).toHaveBeenCalledExactlyOnceWith(
      expect.objectContaining({ subject: 'profile-a' }),
    );
  });

  it('is left to the next request when a check renewed the token of an unset subject', async () => {
    const { fetch, transport, hooks, session, enterRenewalWindow } = device();
    session({ token: jwt('a', 1), profile: undefined });
    transport
      .enqueue(() => {
        enterRenewalWindow();
        return answer('profile_erased');
      })
      .enqueue(() => answer('profile_erased'));

    await expect(fetch('/me')).rejects.toMatchObject({ code: 'profile_erased' });
    expect(hooks.onProfileErased).not.toHaveBeenCalled();
    await expect(fetch('/me')).rejects.toMatchObject({ code: 'profile_erased' });
    expect(hooks.onProfileErased).toHaveBeenCalledTimes(1);
  });

  it.each([
    ['another account was confirmed and signed out', 'profile-a', null],
    ['the sign-in has a new profile and renewed its token', 'profile-a', jwt('a', 2)],
    ['another account was confirmed and signed out before it', undefined, null],
    ['the account signed in again after another one', undefined, jwt('a', 2)],
  ])('runs no hook when %s (subject at the start %s)', async (_what, profile, token) => {
    const { fetch, transport, hooks, session } = device();
    session({ token: jwt('a', 1), profile });
    transport.enqueue(() => {
      session({ token, profile: undefined });
      return answer('profile_erased');
    });

    await expect(fetch('/items')).rejects.toMatchObject({ code: 'profile_erased' });
    expect(hooks.onProfileErased).not.toHaveBeenCalled();
  });

  it('runs no hook when the check finds the refresh of the next account rejected', async () => {
    const { fetch, transport, hooks, session, enterRenewalWindow } = device({ rejected: true });
    transport.enqueue(() => {
      session({ token: jwt('b', 1), profile: 'profile-b' });
      enterRenewalWindow();
      return answer('profile_erased');
    });

    await expect(fetch('/items')).rejects.toMatchObject({ code: 'profile_erased' });
    expect(hooks.onProfileErased).not.toHaveBeenCalled();
  });

  it.each([
    ['another account', { token: jwt('b', 1), profile: undefined }],
    ['another confirmed account', { token: jwt('b', 1), profile: 'profile-b' }],
    ['a new profile of the same sign-in', { token: jwt('a', 2), profile: 'profile-new' }],
  ])('runs no hook when %s is signed in meanwhile', async (_who, next) => {
    const { fetch, transport, hooks, session } = device();
    transport.enqueue(() => {
      session(next);
      return answer('profile_erased');
    });

    await expect(fetch('/items')).rejects.toMatchObject({ code: 'profile_erased' });
    expect(hooks.onProfileErased).not.toHaveBeenCalled();
  });

  it('leaves the decision to the next request when the profile was confirmed meanwhile', async () => {
    const { fetch, transport, hooks, session } = device();
    session({ token: jwt('a', 1), profile: undefined });
    transport
      .enqueue(() => {
        session({ token: jwt('a', 1), profile: 'profile-a' });
        return answer('profile_erased');
      })
      .enqueue(() => answer('profile_erased'));

    await expect(fetch('/items')).rejects.toMatchObject({ code: 'profile_erased' });
    expect(hooks.onProfileErased).not.toHaveBeenCalled();
    await expect(fetch('/items')).rejects.toMatchObject({ code: 'profile_erased' });
    expect(hooks.onProfileErased).toHaveBeenCalledTimes(1);
  });
});

describe('a second 401 after the replay', () => {
  it('reports exhausted credentials when the check renews the token once more', async () => {
    const { fetch, transport, hooks, enterRenewalWindow } = device();
    transport.enqueue(new Response(null, { status: UNAUTHORIZED })).enqueue(() => {
      enterRenewalWindow();
      return new Response(null, { status: UNAUTHORIZED });
    });

    await expect(fetch('/items')).rejects.toMatchObject({ status: UNAUTHORIZED });
    expect(hooks.onUnauthorizedExhausted).toHaveBeenCalledTimes(1);
  });
});
