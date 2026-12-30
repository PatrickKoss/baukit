import { afterEach, describe, expect, it, jest } from '@jest/globals';
import { fakeAccessToken } from '@baukit/api-runtime/testing';
import type { OidcSession, SecureStoragePort } from '@baukit/auth-native';
import { Platform } from 'react-native';

type UrlListener = (event: { readonly url: string }) => void;

let mockInitialUrl: string | null = null;
const mockUrlListeners: UrlListener[] = [];

jest.mock('expo-constants', () => ({
  __esModule: true,
  default: { expoConfig: { extra: {} } },
}));
jest.mock('expo-linking', () => ({
  getInitialURL: () => Promise.resolve(mockInitialUrl),
  addEventListener: (_event: string, listener: UrlListener) => {
    mockUrlListeners.push(listener);
    return { remove: jest.fn() };
  },
}));

import { decorateSignInClient as defaultDecorateSignInClient } from './client-hook';
import type { SignInClient } from './port';
import {
  decorateSignInClient,
  isQaSessionBootstrapEnabled,
  parseQaSessionBootstrapUrl,
  QA_SESSION_BOOTSTRAP_PATH,
  redirectQaSessionBootstrapPath,
} from './qa-bootstrap';
import { applySignInRedirector, registerSignInRedirector } from './redirect-hook';

function memoryStorage(): SecureStoragePort & {
  readonly values: Map<string, string>;
} {
  const values = new Map<string, string>();
  return {
    values,
    get: (key) => Promise.resolve(values.get(key) ?? null),
    set: (key, value) => {
      values.set(key, value);
      return Promise.resolve();
    },
    delete: (key) => {
      values.delete(key);
      return Promise.resolve();
    },
  };
}

function stubClient(): SignInClient {
  return {
    session: jest.fn(() => undefined),
    initialize: jest.fn(() => Promise.resolve(undefined)),
    subscribe: jest.fn(() => () => undefined),
    subscribeSessionExpired: jest.fn(() => () => undefined),
    subscribeFailure: jest.fn(() => () => undefined),
    accessToken: jest.fn(() => Promise.resolve(undefined)),
    signIn: jest.fn(() =>
      Promise.resolve({
        status: 'cancelled' as const,
        reason: 'cancel' as const,
      }),
    ),
    signOut: jest.fn(() => Promise.resolve({ providerLogout: 'completed' as const })),
    clearSession: jest.fn(() => Promise.resolve()),
  };
}

afterEach(() => {
  mockInitialUrl = null;
  mockUrlListeners.length = 0;
  registerSignInRedirector(undefined);
});

describe('QA session bootstrap', () => {
  const validToken = fakeAccessToken({
    sub: 'qa-user-1',
    exp: Math.floor(Date.now() / 1000) + 300,
  });

  it('keeps the default client hook fail-closed without Metro QA swap', () => {
    const base = stubClient();
    const wrapped = defaultDecorateSignInClient(base, {
      storage: memoryStorage(),
      storageKeyPrefix: 'app.oidc',
      scheme: 'app',
      enabled: true,
    });
    expect(wrapped).toBe(base);
    expect(
      applySignInRedirector(`app://${QA_SESSION_BOOTSTRAP_PATH}#access_token=${validToken}`),
    ).toBeUndefined();
  });

  it('stays disabled by default when extra.qaSessionBootstrap is absent', () => {
    expect(isQaSessionBootstrapEnabled()).toBe(false);
    const base = stubClient();
    const wrapped = decorateSignInClient(base, {
      storage: memoryStorage(),
      storageKeyPrefix: 'app.local-oidc',
      scheme: 'app',
    });
    expect(wrapped).toBe(base);
    expect(
      applySignInRedirector(`app://${QA_SESSION_BOOTSTRAP_PATH}#access_token=${validToken}`),
    ).toBeUndefined();
  });

  it('refuses to activate on web so tokens are never written to browser storage', () => {
    const originalOs = Platform.OS;
    Object.defineProperty(Platform, 'OS', { value: 'web', configurable: true });
    try {
      const base = stubClient();
      const wrapped = decorateSignInClient(base, {
        storage: memoryStorage(),
        storageKeyPrefix: 'app.local-oidc',
        scheme: 'app',
        enabled: true,
      });
      expect(wrapped).toBe(base);
    } finally {
      Object.defineProperty(Platform, 'OS', {
        value: originalOs,
        configurable: true,
      });
    }
  });

  it('parses valid bootstrap URLs and rejects query-only, foreign, or malformed URLs', () => {
    const url = `app://${QA_SESSION_BOOTSTRAP_PATH}#access_token=${validToken}&expires_in=120`;
    expect(parseQaSessionBootstrapUrl(url, 'app', 1_000)).toEqual({
      subject: 'qa-user-1',
      accessToken: validToken,
      issuedAt: 1_000,
      expiresAt: 121_000,
    });
    expect(
      parseQaSessionBootstrapUrl(
        `app://${QA_SESSION_BOOTSTRAP_PATH}?access_token=${validToken}`,
        'app',
      ),
    ).toBeUndefined();
    expect(
      parseQaSessionBootstrapUrl(
        `other://${QA_SESSION_BOOTSTRAP_PATH}#access_token=${validToken}`,
        'app',
      ),
    ).toBeUndefined();
    expect(
      parseQaSessionBootstrapUrl(
        `app://${QA_SESSION_BOOTSTRAP_PATH}#access_token=not-a-jwt`,
        'app',
      ),
    ).toBeUndefined();
    expect(
      parseQaSessionBootstrapUrl(
        `app://${QA_SESSION_BOOTSTRAP_PATH}#access_token=${validToken}&expires_in=-1`,
        'app',
      ),
    ).toBeUndefined();
    expect(
      redirectQaSessionBootstrapPath(`app://${QA_SESSION_BOOTSTRAP_PATH}#access_token=x`, 'app'),
    ).toBe('/');
    expect(redirectQaSessionBootstrapPath('app://settings', 'app')).toBeUndefined();
  });

  it('seeds SecureStore and notifies subscribers on initial and incoming deep links when enabled', async () => {
    const storage = memoryStorage();
    const base = stubClient();
    mockInitialUrl = `app://${QA_SESSION_BOOTSTRAP_PATH}#access_token=${validToken}&expires_in=60`;
    const wrapped = decorateSignInClient(base, {
      storage,
      storageKeyPrefix: 'app.local-oidc',
      scheme: 'app',
      enabled: true,
      now: () => 5_000,
    });

    expect(applySignInRedirector(mockInitialUrl)).toBe('/');
    const observed: (OidcSession | undefined)[] = [];
    const unsubscribe = wrapped.subscribe((next) => observed.push(next));
    const session = await wrapped.initialize();
    expect(session?.subject).toBe('qa-user-1');
    expect(wrapped.session()?.accessToken).toBe(validToken);
    expect(await wrapped.accessToken()).toBe(validToken);
    expect(storage.values.has('app.local-oidc.session')).toBe(true);
    expect(observed).toHaveLength(1);

    const nextToken = fakeAccessToken({
      sub: 'qa-user-2',
      exp: Math.floor(Date.now() / 1000) + 300,
    });
    mockUrlListeners[0]?.({
      url: `app://${QA_SESSION_BOOTSTRAP_PATH}#access_token=${nextToken}`,
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(wrapped.session()?.subject).toBe('qa-user-2');

    await wrapped.signOut();
    expect(wrapped.session()).toBeUndefined();
    unsubscribe();
  });

  it('passes on the failures that the client hides', () => {
    const stop = jest.fn();
    const subscribeFailure = jest.fn(() => stop);
    const wrapped = decorateSignInClient(
      { ...stubClient(), subscribeFailure },
      {
        storage: memoryStorage(),
        storageKeyPrefix: 'app.local-oidc',
        scheme: 'app',
        enabled: true,
      },
    );
    const listener = () => undefined;

    wrapped.subscribeFailure(listener)();

    expect(subscribeFailure).toHaveBeenCalledWith(listener);
    expect(stop).toHaveBeenCalledTimes(1);
  });

  it.each(['signOut', 'clearSession'] as const)(
    'keeps the account that signed in while %s was running',
    async (end) => {
      let finish: () => void = () => undefined;
      const running = new Promise<void>((resolve) => {
        finish = resolve;
      });
      const wrapped = decorateSignInClient(
        {
          ...stubClient(),
          signOut: () => running.then(() => ({ providerLogout: 'completed' as const })),
          clearSession: () => running,
        },
        {
          storage: memoryStorage(),
          storageKeyPrefix: 'app.local-oidc',
          scheme: 'app',
          enabled: true,
          now: () => 5_000,
        },
      );
      const observed: (string | undefined)[] = [];
      wrapped.subscribe((next) => observed.push(next?.subject));
      const ending = wrapped[end]();
      mockUrlListeners[0]?.({
        url: `app://${QA_SESSION_BOOTSTRAP_PATH}#access_token=${validToken}`,
      });
      await Promise.resolve();
      await Promise.resolve();

      finish();
      await ending;

      expect(wrapped.session()?.subject).toBe('qa-user-1');
      expect(observed.at(-1)).toBe('qa-user-1');
    },
  );
});
