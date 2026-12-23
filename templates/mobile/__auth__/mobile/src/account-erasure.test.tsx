import type { PropsWithChildren } from 'react';
import type { ClearSessionOptions, OidcSession, SessionExpiredEvent } from '@baukit/auth-native';
import type { ApiRuntime } from '@baukit/api-runtime';
import { act, render, waitFor } from '@testing-library/react-native';

type Listener<T> = (value: T) => void;
const mockSignIn = {
  session: undefined as OidcSession | undefined,
  sessions: new Set<Listener<OidcSession | undefined>>(),
  expired: new Set<Listener<SessionExpiredEvent>>(),
};

function mockListen<T>(listeners: Set<Listener<T>>, listener: Listener<T>) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

function mockEndSession() {
  mockSignIn.session = undefined;
  for (const listener of mockSignIn.sessions) listener(undefined);
}

{% if context.pwa and not context.web and context.auth_oidc %}/** The provider below the browser client, so the test runs the path of the web build. */
function mockClient() {
  const { browserSignInClient } = jest.requireActual<typeof import('./sign-in/browser-client')>(
    './sign-in/browser-client',
  );
  return browserSignInClient(() => ({
    login: () => Promise.resolve(),
    handleCallback: () => Promise.resolve(false),
    accessToken: () => Promise.resolve(mockSignIn.session?.accessToken),
    subscribeSessionExpired: (listener: Listener<SessionExpiredEvent>) =>
      mockListen(mockSignIn.expired, listener),
    logout: ({ onSignedOut }: { readonly onSignedOut?: () => void } = {}) => {
      mockEndSession();
      onSignedOut?.();
      return Promise.resolve(true);
    },
    clearSession: ({ erased }: ClearSessionOptions = {}) => {
      mockEndSession();
      for (const listener of mockSignIn.expired) {
        listener({
          type: 'session-expired',
          reason: 'profile_erased',
          ...(erased === undefined ? {} : { erased }),
        });
      }
    },
  }));
}
{% else %}function mockClient() {
  return {
    session: () => mockSignIn.session,
    initialize: () => Promise.resolve(mockSignIn.session),
    subscribe: (listener: Listener<OidcSession | undefined>) =>
      mockListen(mockSignIn.sessions, listener),
    subscribeSessionExpired: (listener: Listener<SessionExpiredEvent>) =>
      mockListen(mockSignIn.expired, listener),
    accessToken: () => Promise.resolve(mockSignIn.session?.accessToken),
    signOut: () => {
      mockEndSession();
      return Promise.resolve({ providerLogout: 'completed' });
    },
    clearSession: ({ erased }: ClearSessionOptions = {}) => {
      mockEndSession();
      for (const listener of mockSignIn.expired) {
        listener({
          type: 'session-expired',
          reason: 'profile_erased',
          ...(erased === undefined ? {} : { erased }),
        });
      }
      return Promise.resolve();
    },
  };
}
{% endif %}
{% if context.auth_oidc %}jest.mock('expo-auth-session', () => ({ makeRedirectUri: () => 'product://oauth' }));
jest.mock('@baukit/auth-native/expo', () => ({
  completeExpoAuthSession: jest.fn(),
  createExpoOidcClient: () => mockClient(),
}));
{% if context.pwa and not context.web %}jest.mock('./sign-in/client-hook', () => ({ decorateSignInClient: (client: unknown) => client }));
{% endif %}{% else %}jest.mock('./sign-in/local', () => ({
  signInAdapter: { providerLabel: 'local Keycloak', client: mockClient() },
}));
{% endif %}
const mockFetch = jest.fn<Promise<Response>, []>();
jest.mock('./authenticated-api', () => {
  const actual = jest.requireActual<typeof import('./authenticated-api')>('./authenticated-api');
  return {
    ...actual,
    createAuthenticatedApiRuntime: (
      options: Parameters<typeof actual.createAuthenticatedApiRuntime>[0],
    ): ApiRuntime => actual.createAuthenticatedApiRuntime({ ...options, fetch: () => mockFetch() }),
  };
});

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
jest.mock('expo-crypto', () => {
  const { createHash } = jest.requireActual<typeof import('node:crypto')>('node:crypto');
  return {
    CryptoDigestAlgorithm: { SHA256: 'SHA-256' },
    digestStringAsync: (_algorithm: string, value: string) =>
      Promise.resolve(createHash('sha256').update(value).digest('hex')),
  };
});

const mockOpened: string[] = [];
const mockDeleteDatabase = jest.fn<Promise<void>, [string]>(() => Promise.resolve());
jest.mock('expo-sqlite', () => ({
  openDatabaseAsync: (name: string) => {
    mockOpened.push(name);
    return Promise.resolve({
      execAsync: () => Promise.resolve(),
      closeAsync: () => Promise.resolve(),
    });
  },
  deleteDatabaseAsync: (name: string) => mockDeleteDatabase(name),
}));
const mockClosed = jest.fn(() => Promise.resolve());
jest.mock('@baukit/data-contracts-expo-sqlite', () => ({
  ...jest.requireActual<typeof import('@baukit/data-contracts-expo-sqlite')>(
    '@baukit/data-contracts-expo-sqlite',
  ),
  ExpoSqliteStore: class {
    public initialize = () => Promise.resolve();
    public close = () => mockClosed();
  },
}));
jest.mock('./analytics', () => ({ loadAnalytics: () => Promise.resolve({ reset: jest.fn() }) }));
jest.mock('./consent', () => ({
  loadAccountConsent: () => Promise.resolve({ forget: jest.fn() }),
  useAccountConsent: jest.fn(),
}));
jest.mock('./app-shell', () => ({ AppShell: ({ children }: PropsWithChildren) => children }));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});
jest.mock('./profile-failure', () => ({ ProfileFailure: () => null }));
jest.mock('./sign-in-return', () => ({
  useLinkForOneAccount: jest.fn(),
  useSignInReturn: jest.fn(),
}));
{% if context.pwa and not context.web %}jest.mock('./web-sign-in-return', () => ({ useWebSignInReturn: jest.fn() }));
{% endif %}jest.mock('@baukit/navigation/expo-router', () => ({ useWebHistorySnapshot: jest.fn() }));
jest.mock('expo-router', () => ({
  Stack: Object.assign(() => null, { Protected: () => null, Screen: () => null }),
}));

import RootLayout from '../app/_layout';
import { authClient } from './auth';

const FIRST_TOKEN = 1_000;
const RENEWED_TOKEN = 2_000;
const TOKEN_LIFETIME_MS = 300_000;

function signedIn(subject: string, iat: number): OidcSession {
  const issuedAt = Date.now();
  const expiresAt = issuedAt + TOKEN_LIFETIME_MS;
  const account = { iss: 'https://id.example.test', sub: subject, sid: `session-of-${subject}` };
  const claims = { ...account, iat, exp: Math.floor(expiresAt / 1_000) };
  const accessToken = `header.${btoa(JSON.stringify(claims)).replace(/=+$/u, '')}.signature-of-${subject}-${String(iat)}`;
  return { subject, accessToken, issuedAt, expiresAt };
}

/** Signs in, confirms the profile and waits for its database. */
async function openApp(subject: string, id: string) {
  mockOpened.length = 0;
  mockSignIn.session = signedIn(subject, FIRST_TOKEN);
  mockFetch.mockResolvedValueOnce(Response.json({ id, subject }));
  const app = await render(<RootLayout />);
  await waitFor(() => {
    expect(mockOpened).toHaveLength(1);
  });
  return { app, database: mockOpened[0] ?? '' };
}

async function visitAndSignOut(subject: string, id: string) {
  const { app } = await openApp(subject, id);
  mockClosed.mockClear();
  await act(async () => {
    await authClient.signOut();
  });
  await waitFor(() => {
    expect(mockClosed).toHaveBeenCalledTimes(1);
  });
  await app.unmount();
}

async function startWithErasedProfile(subject: string) {
  mockSignIn.session = signedIn(subject, RENEWED_TOKEN);
  const error = { code: 'profile_erased', message: 'erased', requestId: 'request', details: {} };
  mockFetch.mockResolvedValueOnce(Response.json({ error }, { status: 401 }));
  await render(<RootLayout />);
  await waitFor(() => {
    expect(mockSignIn.session).toBeUndefined();
  });
}

const registry = () => [...mockSecureStore.values()].join('');

beforeEach(() => {
  mockSecureStore.clear();
  mockDeleteDatabase.mockClear();
});

it('deletes the database of an account whose profile is gone when the app starts again', async () => {
  await visitAndSignOut('account-b', 'profile-b');
  const { app, database } = await openApp('account-a', 'profile-a');
  await app.unmount();

  await startWithErasedProfile('account-a');

  await waitFor(() => {
    expect(mockDeleteDatabase.mock.calls).toEqual([[database]]);
  });
});

it('keeps every database when the erased account never used this device', async () => {
  await visitAndSignOut('account-a', 'profile-c');
  await visitAndSignOut('account-b', 'profile-d');

  await startWithErasedProfile('account-c');
  await act(() => new Promise((resolve) => setTimeout(resolve, 0)));

  expect(mockDeleteDatabase).not.toHaveBeenCalled();
  expect(registry()).toContain('profile-c');
  expect(registry()).toContain('profile-d');
});
