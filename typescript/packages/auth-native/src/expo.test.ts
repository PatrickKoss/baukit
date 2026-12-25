import { afterEach, describe, expect, it, vi } from 'vitest';

interface AuthRequestConfig {
  readonly extraParams?: Readonly<Record<string, string>>;
  readonly state?: string;
  readonly prompt?: string;
}

const authRequestConfigs: AuthRequestConfig[] = [];
const promptResults: unknown[] = [];
const DEFAULT_STATE = 'auth-session-state';

interface OpenOptions {
  readonly createTask?: boolean;
}

/** A page in a task of its own outlives the app, and Android shows it again instead of a new page. */
const leftover = { page: false };

function showsNewPage({ createTask = true }: OpenOptions = {}): boolean {
  return !createTask || !leftover.page;
}

const pages = { opened: 0 };
const device = vi.hoisted(() => ({ OS: 'android', link: null as string | null }));

vi.mock('react-native', () => ({ Platform: device }));
vi.mock('expo-linking', () => ({ getLinkingURL: () => device.link }));

vi.mock('expo-auth-session', () => ({
  AuthRequest: class {
    public readonly state: string;
    public codeVerifier: string | undefined;

    public constructor(config: AuthRequestConfig) {
      authRequestConfigs.push(config);
      this.state = config.state ?? DEFAULT_STATE;
    }

    public makeAuthUrlAsync() {
      this.codeVerifier = 'pkce-verifier';
      return Promise.resolve('https://identity.example.test/authorize');
    }

    public async promptAsync(_discovery: unknown, options?: OpenOptions) {
      await this.makeAuthUrlAsync();
      pages.opened += 1;
      if (!showsNewPage(options)) return { type: 'error', params: {} };
      return (
        promptResults.shift() ?? { type: 'success', params: { code: 'code', state: this.state } }
      );
    }
  },
  ResponseType: { Code: 'code' },
}));

vi.mock('expo-secure-store', () => ({
  AFTER_FIRST_UNLOCK_THIS_DEVICE_ONLY: 'after-first-unlock-this-device-only',
  WHEN_UNLOCKED_THIS_DEVICE_ONLY: 'when-unlocked-this-device-only',
  deleteItemAsync: vi.fn(),
  getItemAsync: vi.fn(),
  setItemAsync: vi.fn(),
}));

vi.mock('expo-web-browser', () => ({
  maybeCompleteAuthSession: vi.fn(),
  openAuthSessionAsync: (_url: string, _redirectUri: string, options?: OpenOptions) =>
    Promise.resolve({ type: showsNewPage(options) ? 'success' : 'dismiss' }),
}));

import * as SecureStore from 'expo-secure-store';
import type { AuthorizationRequest, SecureStoragePort } from './index.js';
import { createExpoBrowserFlow, createExpoOidcEnvironment } from './expo.js';

const request: AuthorizationRequest = {
  authorizationEndpoint: 'https://identity.example.test/authorize',
  clientId: 'product-mobile',
  redirectUri: 'product://oauth',
  scopes: ['openid'],
};

const zeroBytes = (size: number) => new Uint8Array(size);

afterEach(() => {
  authRequestConfigs.length = 0;
  leftover.page = false;
});

describe('createExpoOidcEnvironment', () => {
  it('preserves a product-owned storage port', () => {
    const storage: SecureStoragePort = {
      get: vi.fn(),
      set: vi.fn(),
      delete: vi.fn(),
    };

    const environment = createExpoOidcEnvironment({ storage });

    expect(environment.storage).toBe(storage);
  });

  it.each([
    [undefined, SecureStore.WHEN_UNLOCKED_THIS_DEVICE_ONLY],
    [{ keychainService: 'tokens' }, SecureStore.WHEN_UNLOCKED_THIS_DEVICE_ONLY],
    [
      { keychainAccessible: SecureStore.AFTER_FIRST_UNLOCK_THIS_DEVICE_ONLY },
      SecureStore.AFTER_FIRST_UNLOCK_THIS_DEVICE_ONLY,
    ],
  ])('keeps a token on the device with options %o', async (secureStoreOptions, accessible) => {
    const { storage } = createExpoOidcEnvironment(
      secureStoreOptions === undefined ? {} : { secureStoreOptions },
    );

    await storage.set('session', 'token');

    expect(SecureStore.setItemAsync).toHaveBeenLastCalledWith(
      'session',
      'token',
      expect.objectContaining({ keychainAccessible: accessible }),
    );
  });
});

describe('the link that started the app', () => {
  afterEach(() => {
    device.OS = 'android';
    device.link = null;
  });

  it('comes from Android, also when it arrives after the environment exists', () => {
    const { startLink } = createExpoOidcEnvironment();
    expect(startLink?.()).toBeNull();
    device.link = 'product://oauth?code=code';
    expect(startLink?.()).toBe('product://oauth?code=code');
  });

  it.each(['ios', 'web'])('is not used on %s, where no answer reaches a new process', (os) => {
    device.OS = os;
    expect(createExpoOidcEnvironment().startLink).toBeUndefined();
  });
});

describe('createExpoBrowserFlow', () => {
  it('hands out the state and the verifier before it opens the page', async () => {
    const openedBefore = pages.opened;
    const seen: unknown[] = [];

    const result = await createExpoBrowserFlow().authorize({
      ...request,
      beforeOpen: async (started) => {
        await Promise.resolve();
        seen.push(started, pages.opened - openedBefore);
      },
    });

    expect(seen).toEqual([{ state: DEFAULT_STATE, codeVerifier: 'pkce-verifier' }, 0]);
    expect(result).toMatchObject({ expectedState: DEFAULT_STATE, codeVerifier: 'pkce-verifier' });
  });

  it('opens a new page after Android ended the app during a sign-in', async () => {
    leftover.page = true;
    const browser = createExpoBrowserFlow();

    await expect(browser.authorize(request)).resolves.toMatchObject({ type: 'success' });
    await expect(
      browser.endSession({
        url: 'https://identity.example.test/logout',
        redirectUri: 'product://oauth',
      }),
    ).resolves.toBe(true);
  });

  it('passes resource and audience to AuthSession while retaining PKCE and state', async () => {
    const result = await createExpoBrowserFlow().authorize({
      ...request,
      audience: 'https://api.example.test',
      resource: 'https://api.example.test',
    });
    expect(authRequestConfigs[0]?.extraParams).toEqual({
      audience: 'https://api.example.test',
      resource: 'https://api.example.test',
    });
    expect(result).toMatchObject({
      type: 'success',
      codeVerifier: 'pkce-verifier',
      expectedState: DEFAULT_STATE,
    });
  });
  it.each(['login', 'create'] as const)('sends prompt=%s to the provider', async (prompt) => {
    await createExpoBrowserFlow().authorize({ ...request, prompt });

    expect(authRequestConfigs[0]?.extraParams).toEqual({ prompt });
  });

  it('sends the languages as ui_locales', async () => {
    await createExpoBrowserFlow().authorize({ ...request, uiLocales: 'de-AT de' });

    expect(authRequestConfigs[0]?.extraParams).toEqual({ ui_locales: 'de-AT de' });
  });

  it.each([
    {
      error: 'temporarily_unavailable',
      error_description: 'authentication_expired',
      reason: 'already_signed_in',
    },
    { error: 'temporarily_unavailable', error_description: 'maintenance', reason: 'other' },
    { error: 'access_denied', reason: 'access_denied' },
    { error: 'server_error', reason: 'other' },
  ])('reports $error with $error_description as $reason', async ({ reason, ...params }) => {
    promptResults.push({ type: 'error', params: { ...params, state: DEFAULT_STATE } });

    await expect(createExpoBrowserFlow().authorize(request)).resolves.toEqual({
      type: 'error',
      reason,
    });
  });

  it('gives no reason of the provider for the answer to another sign-in', async () => {
    promptResults.push({ type: 'error', params: { error: 'access_denied', state: 'foreign' } });

    await expect(createExpoBrowserFlow().authorize(request)).resolves.toEqual({
      type: 'error',
      reason: 'other',
    });
  });

  it('prefixes the decoration to a random nonce', async () => {
    const browser = createExpoBrowserFlow({ randomBytes: zeroBytes });

    const result = await browser.authorize({ ...request, stateDecoration: ['ap1', 'd'] });

    const state = `ap1.d.${'00'.repeat(32)}`;
    expect(authRequestConfigs[0]?.state).toBe(state);
    expect(result).toMatchObject({ type: 'success', state, expectedState: state });
  });

  it('keeps the AuthSession state without a decoration or entropy source', async () => {
    await createExpoBrowserFlow({ randomBytes: zeroBytes }).authorize(request);
    await createExpoBrowserFlow().authorize({ ...request, stateDecoration: ['ap1', 'd'] });

    expect(authRequestConfigs.map((config) => config.state)).toEqual([undefined, undefined]);
  });

  it('falls back to the AuthSession state when decoration fails', async () => {
    const failing = createExpoBrowserFlow({
      randomBytes: () => Promise.reject(new Error('no entropy')),
    });
    const short = createExpoBrowserFlow({ randomBytes: () => new Uint8Array(4) });
    const malformed = createExpoBrowserFlow({ randomBytes: zeroBytes });

    const results = [
      await failing.authorize({ ...request, stateDecoration: ['ap1'] }),
      await short.authorize({ ...request, stateDecoration: ['ap1'] }),
      await malformed.authorize({ ...request, stateDecoration: ['a.b'] }),
    ];

    expect(authRequestConfigs.map((config) => config.state)).toEqual([
      undefined,
      undefined,
      undefined,
    ]);
    for (const result of results) {
      expect(result).toMatchObject({ type: 'success', expectedState: DEFAULT_STATE });
    }
  });
});
