import { describe, expect, it, vi } from 'vitest';

import { ClerkNativeClient } from './clerk.js';
import { NativeOidcClient, type FetchPort, type SecureStoragePort } from './index.js';

const ISSUER = 'https://identity.example.test';

function deferred() {
  let settle: () => void = () => undefined;
  let fail: () => void = () => undefined;
  const promise = new Promise<void>((resolve, reject) => {
    settle = resolve;
    fail = () => {
      reject(new Error('no answer'));
    };
  });
  return { promise, settle, fail };
}

function token(subject: string): string {
  return `header.${btoa(JSON.stringify({ sub: subject, exp: 4_000_000_000 }))}.signature`;
}

async function clerkSignedInAsAlice() {
  const sdk = { user: 'alice', answer: deferred() };
  const client = new ClerkNativeClient();
  client.bind({
    subject: () => sdk.user,
    getToken: () => Promise.resolve(token(sdk.user)),
    signIn: () => Promise.resolve(true),
    signOut: () => sdk.answer.promise,
  });
  await client.initialize();
  return { client, sdk };
}

it.each(['refresh_rejected', 'profile_erased'] as const)(
  'reports %s of a Clerk session before the next account signs in',
  async (reason) => {
    const erased = deferred();
    const sdk = { user: 'alice', isRevoked: false };
    const client = new ClerkNativeClient({
      storage: {
        get: () => Promise.resolve(null),
        set: () => Promise.resolve(),
        delete: () => erased.promise,
      },
      storageKey: 'clerk.session',
    });
    client.bind({
      subject: () => sdk.user,
      getToken: () => Promise.resolve(sdk.isRevoked ? null : token(sdk.user)),
      signIn: () => Promise.resolve(true),
      signOut: () => Promise.resolve(),
    });
    await client.initialize();
    const seen: (string | undefined)[] = [];
    client.subscribe((session) => seen.push(session?.subject));
    client.subscribeSessionExpired((event) => seen.push(event.reason));
    sdk.isRevoked = reason === 'refresh_rejected';
    const ending = sdk.isRevoked
      ? client.accessToken({ forceRefresh: true })
      : client.clearSession({ reason });
    await vi.waitFor(() => {
      expect(client.session()).toBeUndefined();
    });
    Object.assign(sdk, { user: 'bob', isRevoked: false });
    const signingIn = client.signIn();
    await vi.waitFor(() => {
      expect(client.session()?.subject).toBe('bob');
    });

    erased.settle();

    await Promise.all([ending, signingIn]);
    expect(seen).toEqual([undefined, reason, 'bob']);
  },
);

describe('Clerk sign-out that is answered late', () => {
  it.each([
    ['confirms the end', 'settle', 'completed'],
    ['fails', 'fail', 'failed'],
  ] as const)('keeps the next account when it %s', async (_what, end, providerLogout) => {
    const { client, sdk } = await clerkSignedInAsAlice();
    const signingOut = client.signOut();
    await client.clearSession({ reason: 'profile_erased' });
    sdk.user = 'bob';
    await client.signIn();
    const changes = vi.fn();
    client.subscribe(changes);

    sdk.answer[end]();

    await expect(signingOut).resolves.toEqual({ providerLogout });
    expect(client.session()?.subject).toBe('bob');
    await expect(client.accessToken()).resolves.toBe(token('bob'));
    expect(changes).not.toHaveBeenCalled();
  });

  it('keeps an account that the SDK changed to on its own', async () => {
    const { client, sdk } = await clerkSignedInAsAlice();
    const signingOut = client.signOut();
    await Promise.resolve();
    sdk.user = 'bob';
    await client.accessToken();

    sdk.answer.settle();

    await signingOut;
    expect(client.session()?.subject).toBe('bob');
  });

  it('signs out when a token of the same account arrives first', async () => {
    const { client, sdk } = await clerkSignedInAsAlice();
    const signingOut = client.signOut();
    await client.accessToken({ forceRefresh: true });

    sdk.answer.settle();

    await signingOut;
    expect(client.session()).toBeUndefined();
  });
});

/** Alice is signed in. The next sign-in is one of bob. */
async function oidcSignedInAsAlice() {
  const values = new Map<string, string>();
  const removal = { answer: Promise.resolve() };
  const storage: SecureStoragePort = {
    get: (key) => Promise.resolve(values.get(key) ?? null),
    set: (key, value) => {
      values.set(key, value);
      return Promise.resolve();
    },
    delete: async (key) => {
      if (key.endsWith('.session')) await removal.answer;
      values.delete(key);
    },
  };
  let subject = 'alice';
  const fetch: FetchPort = (url) => {
    const body = url.endsWith('/openid-configuration')
      ? {
          issuer: ISSUER,
          authorization_endpoint: `${ISSUER}/authorize`,
          token_endpoint: `${ISSUER}/token`,
          userinfo_endpoint: `${ISSUER}/userinfo`,
        }
      : url.endsWith('/token')
        ? { access_token: `access-${subject}`, expires_in: 600 }
        : { sub: subject };
    return Promise.resolve(
      new Response(JSON.stringify(body), { headers: { 'content-type': 'application/json' } }),
    );
  };
  const browser = deferred();
  const client = new NativeOidcClient(
    {
      issuer: ISSUER,
      clientId: 'mobile',
      redirectUri: 'product://oauth',
      storageKeyPrefix: 'native-test',
    },
    {
      fetch,
      storage,
      browser: {
        authorize: async () => {
          if (subject === 'bob') await browser.promise;
          return {
            type: 'success',
            code: 'code',
            state: 'state',
            expectedState: 'state',
            codeVerifier: 'verifier',
          };
        },
        endSession: () => Promise.resolve(true),
      },
      now: () => 1_000,
    },
  );
  await client.signIn();

  /** Holds the delete of alice's session until bob, whose browser page is open, has signed in. */
  const whileBobSignsIn = async (end: () => Promise<unknown>) => {
    const held = deferred();
    subject = 'bob';
    const signingIn = client.signIn();
    await new Promise((resolve) => setTimeout(resolve, 0));
    removal.answer = held.promise;
    const ending = end();
    browser.settle();
    await vi.waitFor(() => {
      expect(client.session()?.subject).toBe('bob');
    });
    return { held, ending, signingIn };
  };
  return { client, whileBobSignsIn };
}

describe('OIDC session end that secure storage answers late', () => {
  it('does not bring back the old account over the next one when the delete fails', async () => {
    const { client, whileBobSignsIn } = await oidcSignedInAsAlice();
    const { held, ending, signingIn } = await whileBobSignsIn(() => client.signOut());
    const rejected = expect(ending).rejects.toMatchObject({ code: 'storage_failed' });

    held.fail();

    await Promise.all([rejected, signingIn]);
    expect(client.session()?.subject).toBe('bob');
  });

  it.each(['refresh_rejected', 'profile_erased'] as const)(
    'reports %s before the next account signs in',
    async (reason) => {
      const { client, whileBobSignsIn } = await oidcSignedInAsAlice();
      const seen: (string | undefined)[] = [];
      client.subscribe((session) => seen.push(session?.subject));
      client.subscribeSessionExpired((event) => seen.push(event.reason));
      const { held, ending, signingIn } = await whileBobSignsIn(() =>
        reason === 'profile_erased'
          ? client.clearSession({ reason })
          : client.accessToken({ forceRefresh: true }),
      );

      held.settle();

      await Promise.all([ending, signingIn]);
      expect(seen).toEqual([undefined, reason, 'bob']);
    },
  );

  it('still reports the erased profile, whose local data has to go', async () => {
    const { client, whileBobSignsIn } = await oidcSignedInAsAlice();
    const expired = vi.fn();
    client.subscribeSessionExpired(expired);
    const erased = { profileId: 'alice' };
    const { held, ending, signingIn } = await whileBobSignsIn(() =>
      client.clearSession({ reason: 'profile_erased', erased }),
    );

    held.settle();

    await Promise.all([ending, signingIn]);
    expect(client.session()?.subject).toBe('bob');
    expect(expired).toHaveBeenCalledWith({
      type: 'session-expired',
      reason: 'profile_erased',
      erased,
    });
  });
});
