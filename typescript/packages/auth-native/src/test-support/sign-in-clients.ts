import { expect, vi } from 'vitest';

import { ClerkNativeClient } from '../clerk.js';
import {
  NativeOidcClient,
  type FetchPort,
  type NativeOidcEnvironment,
  type SecureStoragePort,
} from '../index.js';

const ISSUER = 'https://identity.example.test';
const A_DAY_LATER = 86_400_000;

export function deferred() {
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

export function token(subject: string): string {
  return `header.${btoa(JSON.stringify({ sub: subject, exp: 4_000_000_000 }))}.signature`;
}

/** Alice is signed in, and the device deletes a saved session only after `erased`. */
export async function clerkWithHeldStorage() {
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
  return { client, sdk, erased };
}

/** Alice is signed in. The next sign-in is one of bob. */
export async function oidcSignedInAsAlice() {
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
  let isRefused = false;
  const fetch: FetchPort = (url, init) => {
    if (isRefused && String(init?.body).includes('grant_type=refresh_token')) {
      return Promise.resolve(Response.json({ error: 'invalid_grant' }, { status: 400 }));
    }
    const body = url.endsWith('/openid-configuration')
      ? {
          issuer: ISSUER,
          authorization_endpoint: `${ISSUER}/authorize`,
          token_endpoint: `${ISSUER}/token`,
          userinfo_endpoint: `${ISSUER}/userinfo`,
        }
      : url.endsWith('/token')
        ? {
            access_token: `access-${subject}`,
            refresh_token: `refresh-${subject}`,
            expires_in: 600,
          }
        : { sub: subject };
    return Promise.resolve(
      new Response(JSON.stringify(body), { headers: { 'content-type': 'application/json' } }),
    );
  };
  const browser = deferred();
  const config = {
    issuer: ISSUER,
    clientId: 'mobile',
    redirectUri: 'product://oauth',
    storageKeyPrefix: 'native-test',
  };
  const environment: NativeOidcEnvironment = {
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
  };
  const client = new NativeOidcClient(config, environment);
  await client.signIn();

  /** Holds the delete of alice's session until bob, whose browser page is open, has signed in. */
  const whileBobSignsIn = async (end: () => Promise<unknown>) => {
    const held = deferred();
    subject = 'bob';
    const signingIn = client.signIn();
    await new Promise((resolve) => setTimeout(resolve, 0));
    removal.answer = held.promise;
    const ending = end();
    await vi.waitFor(() => {
      expect(client.session()).toBeUndefined();
    });
    browser.settle();
    await vi.waitFor(() => {
      expect(client.session()?.subject).toBe('bob');
    });
    return { held, ending, signingIn };
  };
  const refuseRefresh = () => {
    isRefused = true;
    return client.accessToken({ forceRefresh: true });
  };

  /** The client of the next app start, whose saved session is over and refused by the provider. */
  const restartRefused = () => {
    isRefused = true;
    return new NativeOidcClient(
      { ...config, refreshOnRestore: true },
      { ...environment, now: () => A_DAY_LATER },
    );
  };
  return { client, removal, refuseRefresh, restartRefused, whileBobSignsIn };
}
