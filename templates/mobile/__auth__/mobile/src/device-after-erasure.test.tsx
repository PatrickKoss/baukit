import type { PropsWithChildren } from 'react';
import { unverifiedTokenAccount, type ClearSessionOptions } from '@baukit/api-runtime';
import { fakeAccessToken } from '@baukit/api-runtime/testing';
import { accountLeftovers } from '@baukit/data-contracts/testing';
import { act, render, waitFor } from '@testing-library/react-native';

const mockSecureStore = new Map<string, string>();
jest.mock('expo-secure-store', () => ({
  getItemAsync: (key: string) => Promise.resolve(mockSecureStore.get(key) ?? null),
  setItemAsync: (key: string, value: string) => {
    mockSecureStore.set(key, value);
    return Promise.resolve();
  },
  deleteItemAsync: (key: string) => {
    mockSecureStore.delete(key);
    return Promise.resolve();
  },
}));
const mockAsyncStorage = new Map<string, string>();
jest.mock('@react-native-async-storage/async-storage', () => ({
  getItem: (key: string) => Promise.resolve(mockAsyncStorage.get(key) ?? null),
  setItem: (key: string, value: string) => {
    mockAsyncStorage.set(key, value);
    return Promise.resolve();
  },
  removeItem: (key: string) => {
    mockAsyncStorage.delete(key);
    return Promise.resolve();
  },
}));
/** The path of each database file by its name. */
const mockDatabases = new Map<string, string>();
jest.mock('expo-sqlite', () => {
  const { mkdtempSync, rmSync } = jest.requireActual<typeof import('node:fs')>('node:fs');
  const { tmpdir } = jest.requireActual<typeof import('node:os')>('node:os');
  const { join } = jest.requireActual<typeof import('node:path')>('node:path');
  const { NodeSqliteDatabase } = jest.requireActual<
    typeof import('@baukit/data-contracts-expo-sqlite/testing')
  >('@baukit/data-contracts-expo-sqlite/testing');
  return {
    openDatabaseAsync: (name: string) => {
      const path = mockDatabases.get(name) ?? join(mkdtempSync(join(tmpdir(), 'app-')), 'database');
      mockDatabases.set(name, path);
      return Promise.resolve(new NodeSqliteDatabase(path));
    },
    deleteDatabaseAsync: (name: string) => {
      const path = mockDatabases.get(name);
      if (path !== undefined) rmSync(join(path, '..'), { recursive: true, force: true });
      mockDatabases.delete(name);
      return Promise.resolve();
    },
  };
});
jest.mock('expo-crypto', () => {
  const { createHash, randomUUID } =
    jest.requireActual<typeof import('node:crypto')>('node:crypto');
  return {
    CryptoDigestAlgorithm: { SHA256: 'SHA-256' },
    digestStringAsync: (_algorithm: string, value: string) =>
      Promise.resolve(createHash('sha256').update(value).digest('hex')),
    randomUUID,
  };
});

type SignIn = Pick<ProductAuth, 'accessToken' | 'subject' | 'sessionExpiredReason' | 'erased'>;
const mockSignIn: { state: SignIn; readonly listeners: Set<() => void> } = {
  state: {},
  listeners: new Set(),
};
function mockChangeSignIn(state: SignIn) {
  mockSignIn.state = state;
  for (const listener of mockSignIn.listeners) listener();
}
jest.mock('./auth', () => ({
  AuthProvider: ({ children }: PropsWithChildren) => children,
  authClient: {
    session: () => (mockSignIn.state.accessToken === undefined ? undefined : mockSignIn.state),
    accessToken: () => Promise.resolve(mockSignIn.state.accessToken),
    subscribeSessionExpired: () => () => undefined,
    clearSession: ({ erased }: ClearSessionOptions = {}) => {
      mockChangeSignIn({ sessionExpiredReason: 'profile_erased', erased });
      return Promise.resolve();
    },
  },
  useAuth: () => {
    const { useSyncExternalStore } = jest.requireActual<typeof import('react')>('react');
    const state = useSyncExternalStore(
      (listener) => {
        mockSignIn.listeners.add(listener);
        return () => mockSignIn.listeners.delete(listener);
      },
      () => mockSignIn.state,
    );
    return { ...state, ready: true };
  },
}));
jest.mock('./authenticated-api', () => {
  const actual = jest.requireActual<typeof import('./authenticated-api')>('./authenticated-api');
  return {
    createAuthenticatedApiRuntime: (
      options: Parameters<typeof actual.createAuthenticatedApiRuntime>[0],
    ) =>
      actual.createAuthenticatedApiRuntime({
        ...options,
        fetch: (input, init) => globalThis.fetch(input, init),
      }),
  };
});
jest.mock('./app-shell', () => ({ AppShell: ({ children }: PropsWithChildren) => children }));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});
jest.mock('./profile-failure', () => ({ ProfileFailure: () => null }));
jest.mock('./below-notice', () => ({ BelowNotice: ({ children }: PropsWithChildren) => children }));
jest.mock('./sign-in-return', () => ({
  useLinkForOneAccount: jest.fn(),
  useSignInReturn: jest.fn(),
}));
{% if context.pwa and not context.web %}jest.mock('./web-sign-in-return', () => ({ useWebSignInReturn: jest.fn() }));
{% endif %}jest.mock('@baukit/navigation/expo-router', () => ({
  ...jest.requireActual<typeof import('@baukit/navigation/expo-router')>(
    '@baukit/navigation/expo-router',
  ),
  useWebHistorySnapshot: jest.fn(),
}));
const mockScreen: { localData?: AuthenticatedLocalData } = {};
jest.mock('expo-router', () => ({
  Stack: Object.assign(
    () => {
      mockScreen.localData = jest
        .requireActual<typeof import('./local-data')>('./local-data')
        .useAuthenticatedLocalData();
      return null;
    },
    { Protected: () => null, Screen: () => null },
  ),
}));

import RootLayout from '../app/_layout';
import { analyticsStoragePrefix } from './analytics-client';
import { defaultAppearance } from './settings/appearance';
import type { ProductAuth } from './auth';
import { loadAccountConsent } from './consent';
import { createDeleteProfileClient, deleteProfile } from './delete-profile';
import type { AuthenticatedLocalData } from './local-data';
import { PRODUCT_NAME } from './product';
import { openAppPreferenceStore } from './record-store';
import { suiteConnectionStorage } from './suite-connection';

const OPERATION_ID = 'bd6f2039-9143-44c4-b41a-43aa5626b7b2';
const PREFERENCES_DATABASE = `${PRODUCT_NAME}-preferences.db`;
/** What may stay after an erasure. Add a key here only when it belongs to the device. */
const DEVICE_KEYS = [
  `${PRODUCT_NAME}:account-consent:v1`,
  `${analyticsStoragePrefix}:consent`,
  `${analyticsStoragePrefix}:anonymous-id`,
  `${analyticsStoragePrefix}:owed-reset`,
  new RegExp(`^${PRODUCT_NAME}\\.local-data-registry\\.v1`, 'u'),
  PREFERENCES_DATABASE,
];

/** The account under test. The app remembers an erased profile, so each test has its own. */
let account = { subject: '', profileId: '' };
/** What the server does with a deletion request. */
let deletion: 'completes' | 'loses the answer' = 'completes';
let erasedOnServer = false;

function refusal(code: string, status: number): Response {
  const error = { code, message: code, requestId: 'request', details: {} };
  return Response.json({ error }, { status });
}

function answer(path: string, method: string): Response {
  if (path === '/me' && method === 'DELETE') {
    erasedOnServer = true;
    if (deletion === 'loses the answer') throw new TypeError('connection lost');
    return Response.json({
      status: 'completed',
      operationId: OPERATION_ID,
      completedAt: '2026-01-01T00:00:00Z',
    });
  }
  if (erasedOnServer) return refusal('profile_erased', 401);
  if (path === '/me') return Response.json({ id: account.profileId, subject: account.subject });
  if (method === 'GET') return Response.json({ policyVersion: '1', consents: [] });
  return refusal('invalid_request', 400);
}

async function preferenceRows(): Promise<[string, unknown][]> {
  const { openDatabaseAsync } = jest.requireMock<typeof import('expo-sqlite')>('expo-sqlite');
  const database = await openDatabaseAsync(PREFERENCES_DATABASE);
  const rows = await database.getAllAsync<{ id: string; payload: string }>(
    'SELECT id, payload FROM baukit_records',
  );
  await database.closeAsync();
  return rows.map(({ id, payload }) => [id, payload]);
}

async function leftovers() {
  return accountLeftovers({
    stores: {
      secureStore: mockSecureStore,
      asyncStorage: mockAsyncStorage,
      databases: [...mockDatabases.keys()].map((name) => [name, ''] as const),
      preferences: await preferenceRows(),
    },
    account: [account.profileId, account.subject],
    deviceKeys: DEVICE_KEYS,
  });
}

function signIn(iat: number) {
  const { subject } = account;
  mockChangeSignIn({ accessToken: fakeAccessToken({ sub: subject, iat }), subject });
}

/** Signs in and leaves data of the account in every store. */
async function fillTheApp() {
  signIn(1_000);
  const app = await render(<RootLayout />);
  await waitFor(() => {
    expect(mockScreen.localData?.state.status).toBe('ready');
  });
  const preferences = await openAppPreferenceStore();
  await preferences.records.put({
    id: account.profileId,
    ...defaultAppearance,
    language: 'en',
    analytics_consent: 'denied',
  });
  await preferences.close();
  await suiteConnectionStorage(account.profileId).save({
    stateNonce: 'nonce',
    returnUrl: 'https://product.example/suite/linked',
    createdAt: Date.now(),
  });
  await act(async () => (await loadAccountConsent()).choose('denied'));
  return app;
}

function deleteAccount() {
  return act(async () =>
    deleteProfile({
      ...account,
      client: await createDeleteProfileClient(account),
      eraseLocalPartition: async () => {
        await mockScreen.localData?.erase(account.profileId);
      },
      resetPreferenceIdentity: () => Promise.resolve(),
    }),
  );
}

let previousFetch: typeof globalThis.fetch;
beforeEach(() => {
  mockSecureStore.clear();
  mockAsyncStorage.clear();
  erasedOnServer = false;
  previousFetch = globalThis.fetch;
  globalThis.fetch = (input, init) => {
    const request = new Request(input, init);
    try {
      return Promise.resolve(answer(new URL(request.url).pathname, request.method));
    } catch (cause) {
      return Promise.reject(cause as Error);
    }
  };
});
afterEach(() => {
  globalThis.fetch = previousFetch;
});

it('leaves nothing of the account on the device after a deletion', async () => {
  account = { subject: 'account-a', profileId: '0b5f6a52-6c0f-4a57-9d0e-3a4f5b6c7d8e' };
  deletion = 'completes';
  const app = await fillTheApp();
  const stores = new Set((await leftovers()).map(({ store }) => store));
  expect([...stores].sort()).toEqual(['asyncStorage', 'databases', 'preferences', 'secureStore']);

  expect((await deleteAccount()).status).toBe('erased');

  await waitFor(async () => {
    expect(await leftovers()).toEqual([]);
  });
  await app.unmount();
});

it('leaves nothing when the answer was lost and the next start hears of the deletion', async () => {
  account = { subject: 'account-b', profileId: '7c1d2e3f-0a4b-4c5d-8e6f-9a0b1c2d3e4f' };
  deletion = 'loses the answer';
  const app = await fillTheApp();
  expect((await deleteAccount()).status).toBe('ambiguous');
  await app.unmount();

  signIn(2_000);
  const nextStart = await render(<RootLayout />);

  await waitFor(async () => {
    expect(await leftovers()).toEqual([]);
  });
  await nextStart.unmount();
});

it('leaves nothing when only the refused renewal of the session tells of the deletion', async () => {
  account = { subject: 'account-d', profileId: '3e4f5a6b-1c2d-4e3f-8a9b-0c1d2e3f4a5b' };
  const app = await fillTheApp();
  await app.unmount();
  const lastToken = fakeAccessToken({ sub: account.subject, iat: 1_000 });

  mockChangeSignIn({
    sessionExpiredReason: 'profile_erased',
    erased: { account: unverifiedTokenAccount(lastToken) },
  });
  const nextStart = await render(<RootLayout />);

  await waitFor(async () => {
    expect(await leftovers()).toEqual([]);
  });
  await nextStart.unmount();
});
