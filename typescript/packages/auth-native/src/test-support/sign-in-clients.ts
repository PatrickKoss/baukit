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

interface Deferred {
  readonly promise: Promise<void>;
  readonly settle: () => void;
  readonly fail: () => void;
}

export function deferred(): Deferred {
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
export async function clerkWithHeldStorage(): Promise<{
  readonly client: ClerkNativeClient;
  readonly sdk: { user: string; isRevoked: boolean };
  readonly erased: Deferred;
}> {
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

interface Provider {
  subject: 'alice' | 'bob';
  isRefused: boolean;
}

function providerFetch(provider: Provider): FetchPort {
  const answerTo = (url: string): Record<string, unknown> => {
    if (url.endsWith('/openid-configuration')) {
      return {
        issuer: ISSUER,
        authorization_endpoint: `${ISSUER}/authorize`,
        token_endpoint: `${ISSUER}/token`,
        userinfo_endpoint: `${ISSUER}/userinfo`,
      };
    }
    if (url.endsWith('/token')) {
      return {
        access_token: `access-${provider.subject}`,
        refresh_token: `refresh-${provider.subject}`,
        expires_in: 600,
      };
    }
    return { sub: provider.subject };
  };
  return (url, init) => {
    const isRefresh =
      init?.body instanceof URLSearchParams && init.body.get('grant_type') === 'refresh_token';
    return Promise.resolve(
      provider.isRefused && isRefresh
        ? Response.json({ error: 'invalid_grant' }, { status: 400 })
        : Response.json(answerTo(url)),
    );
  };
}

function storageWithRemoval(removal: { readonly answer: Promise<void> }): SecureStoragePort {
  const values = new Map<string, string>();
  return {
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
}

function browserHoldingBob(provider: Provider, page: Deferred): NativeOidcEnvironment['browser'] {
  return {
    authorize: async () => {
      if (provider.subject === 'bob') await page.promise;
      return {
        type: 'success',
        code: 'code',
        state: 'state',
        expectedState: 'state',
        codeVerifier: 'verifier',
      };
    },
    endSession: () => Promise.resolve(true),
  };
}

interface SignedInAlice {
  readonly client: NativeOidcClient;
  readonly removal: { answer: Promise<void> };
  readonly refuseRefresh: () => Promise<string | undefined>;
  /** The client of the next app start, whose saved session is over and refused by the provider. */
  readonly restartRefused: () => NativeOidcClient;
  /** Holds the delete of alice's session until bob, whose browser page is open, has signed in. */
  readonly whileBobSignsIn: (end: () => Promise<unknown>) => Promise<{
    readonly held: Deferred;
    readonly ending: Promise<unknown>;
    readonly signingIn: Promise<unknown>;
  }>;
}

/** Alice is signed in. The next sign-in is one of bob. */
export async function oidcSignedInAsAlice(): Promise<SignedInAlice> {
  const provider: Provider = { subject: 'alice', isRefused: false };
  const removal = { answer: Promise.resolve() };
  const page = deferred();
  const config = {
    issuer: ISSUER,
    clientId: 'mobile',
    redirectUri: 'product://oauth',
    storageKeyPrefix: 'native-test',
  };
  const environment: NativeOidcEnvironment = {
    fetch: providerFetch(provider),
    storage: storageWithRemoval(removal),
    browser: browserHoldingBob(provider, page),
    now: () => 1_000,
  };
  const client = new NativeOidcClient(config, environment);
  await client.signIn();

  return {
    client,
    removal,
    whileBobSignsIn: async (end) => {
      const held = deferred();
      provider.subject = 'bob';
      const signingIn = client.signIn();
      await new Promise((resolve) => setTimeout(resolve, 0));
      removal.answer = held.promise;
      const ending = end();
      await vi.waitFor(() => {
        expect(client.session()).toBeUndefined();
      });
      page.settle();
      await vi.waitFor(() => {
        expect(client.session()?.subject).toBe('bob');
      });
      return { held, ending, signingIn };
    },
    refuseRefresh: () => {
      provider.isRefused = true;
      return client.accessToken({ forceRefresh: true });
    },
    restartRefused: () => {
      provider.isRefused = true;
      return new NativeOidcClient(
        { ...config, refreshOnRestore: true },
        { ...environment, now: () => A_DAY_LATER },
      );
    },
  };
}
