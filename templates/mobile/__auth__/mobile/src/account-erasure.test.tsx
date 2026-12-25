import type { PropsWithChildren } from 'react';
import type { ClearSessionOptions, OidcSession, SessionExpiredEvent } from '@baukit/auth-native';
import type { ApiRuntime } from '@baukit/api-runtime';
import { eraseProductProfile } from '@baukit/data-contracts';
import { act, render, waitFor } from '@testing-library/react-native';

type Listener<T> = (value: T) => void;
const mockSignIn = {
  session: undefined as OidcSession | undefined,
  sessions: new Set<Listener<OidcSession | undefined>>(),
  expired: new Set<Listener<SessionExpiredEvent>>(),
  finish: (): void => undefined,
};
const mockScreen: { auth?: ProductAuth; localData?: AuthenticatedLocalData } = {};

function mockListen<T>(listeners: Set<Listener<T>>, listener: Listener<T>) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

function mockEndSession() {
  mockSignIn.session = undefined;
  for (const listener of mockSignIn.sessions) listener(undefined);
}

function mockPublish(session: OidcSession) {
  mockSignIn.session = session;
  for (const listener of mockSignIn.sessions) listener(session);
}

function mockExpire(event: Omit<SessionExpiredEvent, 'type'>) {
  mockEndSession();
  for (const listener of mockSignIn.expired) listener({ type: 'session-expired', ...event });
}

function mockBrowserPage(): Promise<void> {
  return new Promise((resolve) => {
    mockSignIn.finish = resolve;
  });
}

{% if context.pwa and not context.web and context.auth_oidc %}/** The provider below the browser client, so the test runs the path of the web build. */
function mockClient() {
  const { browserSignInClient } = jest.requireActual<typeof import('./sign-in/browser-client')>(
    './sign-in/browser-client',
  );
  return browserSignInClient(() => ({
    login: () => mockBrowserPage(),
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
      mockExpire({ reason: 'profile_erased', ...(erased === undefined ? {} : { erased }) });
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
    signIn: async () => {
      await mockBrowserPage();
      return { status: 'success', subject: mockSignIn.session?.subject ?? '' };
    },
    clearSession: ({ erased }: ClearSessionOptions = {}) => {
      mockExpire({ reason: 'profile_erased', ...(erased === undefined ? {} : { erased }) });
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
const mockDeletePreferences = jest.fn(() => Promise.resolve());
jest.mock('./record-store', () => ({
  openAppPreferenceStore: () =>
    Promise.resolve({
      records: { delete: mockDeletePreferences },
      close: () => Promise.resolve(),
    }),
}));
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
jest.mock('expo-router', () => ({
  Stack: Object.assign(
    () => {
      mockScreen.auth = jest.requireActual<typeof import('./auth')>('./auth').useAuth();
      mockScreen.localData = jest
        .requireActual<typeof import('./local-data')>('./local-data')
        .useAuthenticatedLocalData();
      return null;
    },
    { Protected: () => null, Screen: () => null },
  ),
}));

import RootLayout from '../app/_layout';
import { listItems } from './api';
import { authClient, type ProductAuth } from './auth';
import {
  type AuthenticatedLocalData,
  AuthenticatedLocalDataProvider,
  useAuthenticatedLocalData,
} from './local-data';
import { suiteConnectionStorage } from './suite-connection';

const FIRST_TOKEN = 1_000;
const RENEWED_TOKEN = 2_000;
const TOKEN_LIFETIME_MS = 300_000;

const STARTED_CONNECTION = {
  stateNonce: 'nonce',
  returnUrl: 'https://product.example/suite/linked',
  createdAt: Date.now(),
};

function signedIn(subject: string, iat: number): OidcSession {
  const issuedAt = Date.now();
  const expiresAt = issuedAt + TOKEN_LIFETIME_MS;
  const account = { iss: 'https://id.example.test', sub: subject, sid: `session-of-${subject}` };
  const claims = { ...account, iat, exp: Math.floor(expiresAt / 1_000) };
  const accessToken = `header.${btoa(JSON.stringify(claims)).replace(/=+$/u, '')}.signature-of-${subject}-${String(iat)}`;
  return { subject, accessToken, issuedAt, expiresAt };
}

/** Starts the app as a new process does: its client holds no session of the last start. */
async function startApp(session: OidcSession) {
  await authClient.signOut();
  mockSignIn.session = session;
  return render(<RootLayout />);
}

/** Signs in, confirms the profile and waits for its database. */
async function openApp(subject: string, id: string) {
  mockOpened.length = 0;
  mockFetch.mockResolvedValueOnce(Response.json({ id, subject }));
  const app = await startApp(signedIn(subject, FIRST_TOKEN));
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

function profileErased(): Response {
  const error = { code: 'profile_erased', message: 'erased', requestId: 'request', details: {} };
  return Response.json({ error }, { status: 401 });
}

/** Sends a request of the signed-in account. `refuse` answers that its profile is erased. */
async function openRequest() {
  const sent = mockFetch.mock.calls.length;
  let answer: (response: Response) => void = () => undefined;
  mockFetch.mockReturnValueOnce(
    new Promise((resolve) => {
      answer = resolve;
    }),
  );
  const items = listItems();
  await waitFor(() => {
    expect(mockFetch).toHaveBeenCalledTimes(sent + 1);
  });
  return {
    refuse: async () => {
      answer(profileErased());
      await expect(items).rejects.toMatchObject({ code: 'profile_erased' });
    },
  };
}

/** The next account signs in without a restart. Resolves the name of its database. */
async function signInNext(subject: string, id: string): Promise<string> {
  const opened = mockOpened.length;
  mockFetch.mockResolvedValueOnce(Response.json({ id, subject }));
  await act(async () => {
    mockPublish(signedIn(subject, FIRST_TOKEN));
    await authClient.accessToken();
  });
  await waitFor(() => {
    expect(mockScreen.localData?.state).toMatchObject({
      status: 'ready',
      partition: { subject: id },
    });
  });
  return mockOpened[opened] ?? '';
}

async function startWithErasedProfile(subject: string) {
  mockFetch.mockResolvedValueOnce(profileErased());
  await startApp(signedIn(subject, RENEWED_TOKEN));
  await waitFor(() => {
    expect(mockSignIn.session).toBeUndefined();
  });
}

type SessionEnd = Omit<SessionExpiredEvent, 'type'>;

const wayBack: Record<string, (end: SessionEnd, next: OidcSession) => Promise<void>> = {
  'arrives without a sign-in': async (end, next) => {
    await act(() => {
      mockExpire(end);
    });
    expect(mockScreen.auth?.sessionExpiredReason).toBe(end.reason);
    await act(async () => {
      mockPublish(next);
      await authClient.accessToken();
    });
  },
  'ends a sign-in that began before the last one expired': async (end, next) => {
    await act(() => {
      void mockScreen.auth?.signIn();
    });
    await act(() => {
      mockExpire(end);
    });
    await act(async () => {
      mockPublish(next);
      mockSignIn.finish();
      await authClient.accessToken();
    });
  },
};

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
  expect(mockDeletePreferences.mock.calls).toEqual([['profile-a']]);
});

it('deletes the database of an account whose refusal arrives while the next one is signed in', async () => {
  const { app, database } = await openApp('account-m', 'profile-m');
  const requests = [await openRequest(), await openRequest()];
  await act(() => authClient.signOut());
  const nextDatabase = await signInNext('account-n', 'profile-n');
  const open = mockScreen.localData?.state;

  await act(async () => {
    for (const { refuse } of requests) await refuse();
  });

  await waitFor(() => {
    expect(registry()).not.toContain('profile-m');
  });
  expect(mockDeleteDatabase.mock.calls).toEqual([[database]]);
  expect(nextDatabase).not.toBe(database);
  expect(mockScreen.localData?.state).toBe(open);
  expect(mockSignIn.session?.subject).toBe('account-n');
  expect(registry()).toContain('profile-n');
  await app.unmount();
});

it('deletes the database of an account whose refusal arrives in the tick of its sign-out', async () => {
  const { app, database } = await openApp('account-o', 'profile-o');
  const { refuse } = await openRequest();

  await act(async () => {
    await authClient.signOut();
    await refuse();
  });

  await waitFor(() => {
    expect(mockDeleteDatabase.mock.calls).toEqual([[database]]);
  });
  await app.unmount();
});

it('tries the deletion again for the next account when it failed while nobody was signed in', async () => {
  const { app, database } = await openApp('account-p', 'profile-p');
  const { refuse } = await openRequest();
  await act(() => authClient.signOut());
  mockDeleteDatabase.mockRejectedValueOnce(new Error('disk unavailable'));
  await act(refuse);
  await waitFor(() => {
    expect(mockDeleteDatabase.mock.calls).toEqual([[database]]);
  });
  expect(registry()).toContain('profile-p');

  await signInNext('account-q', 'profile-q');

  expect(mockDeleteDatabase.mock.calls).toEqual([[database], [database]]);
  expect(registry()).not.toContain('profile-p');
  await app.unmount();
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

it('deletes only the started suite connection of the account that is gone', async () => {
  await suiteConnectionStorage('profile-e').save(STARTED_CONNECTION);
  await suiteConnectionStorage('profile-f').save(STARTED_CONNECTION);
  const { app } = await openApp('account-e', 'profile-e');
  await app.unmount();

  await startWithErasedProfile('account-e');

  await waitFor(async () => {
    expect(await suiteConnectionStorage('profile-e').load()).toBeNull();
  });
  expect(await suiteConnectionStorage('profile-f').load()).toEqual(STARTED_CONNECTION);
});

it('keeps a started suite connection after a sign-out', async () => {
  await suiteConnectionStorage('profile-g').save(STARTED_CONNECTION);
  await visitAndSignOut('account-g', 'profile-g');
  expect(await suiteConnectionStorage('profile-g').load()).toEqual(STARTED_CONNECTION);
});

it('deletes a started suite connection when a deletion succeeds after an outage', async () => {
  const localData: { current?: AuthenticatedLocalData } = {};
  function Probe() {
    localData.current = useAuthenticatedLocalData();
    return null;
  }
  await render(
    <AuthenticatedLocalDataProvider profileId="profile-h" sessionExpiredReason={undefined}>
      <Probe />
    </AuthenticatedLocalDataProvider>,
  );
  await waitFor(() => {
    expect(localData.current?.state.status).toBe('ready');
  });
  await suiteConnectionStorage('profile-h').save(STARTED_CONNECTION);
  mockDeleteDatabase.mockRejectedValueOnce(new Error('disk unavailable'));
  const eraseServerProfile = jest
    .fn<Promise<{ status: 'completed'; operationId: string }>, []>()
    .mockRejectedValueOnce(new TypeError('connection lost'))
    .mockResolvedValueOnce({ status: 'completed', operationId: 'operation' });
  const deleteAccount = () =>
    act(() =>
      eraseProductProfile({
        eraseServerProfile,
        eraseLocalPartition: async () => {
          await localData.current?.erase('profile-h');
        },
        signOut: () => Promise.resolve(),
      }),
    );

  expect((await deleteAccount()).status).toBe('server-failure');
  expect(await suiteConnectionStorage('profile-h').load()).toEqual(STARTED_CONNECTION);
  expect((await deleteAccount()).status).toBe('local-failure');
  expect(await suiteConnectionStorage('profile-h').load()).toBeNull();
});

it('deletes the erased account when the next session arrives before the end is rendered', async () => {
  const { app, database } = await openApp('account-k', 'profile-k');
  mockFetch.mockResolvedValueOnce(Response.json({ id: 'profile-l', subject: 'account-l' }));

  await act(async () => {
    mockExpire({ reason: 'profile_erased', erased: { profileId: 'profile-k' } });
    mockPublish(signedIn('account-l', FIRST_TOKEN));
    await authClient.accessToken();
  });

  await waitFor(() => {
    expect(mockScreen.localData?.state).toMatchObject({
      status: 'ready',
      partition: { subject: 'profile-l' },
    });
  });
  expect(mockDeleteDatabase.mock.calls).toEqual([[database]]);
  await app.unmount();
});

it('deletes the erased account when the app shows a sign-out before the reason arrives', async () => {
  const { app, database } = await openApp('account-r', 'profile-r');
  await act(() => {
    mockEndSession();
  });
  expect(mockScreen.auth?.sessionExpiredReason).toBeUndefined();
  expect(mockDeleteDatabase).not.toHaveBeenCalled();

  await act(() => {
    mockExpire({ reason: 'profile_erased', erased: { profileId: 'profile-r' } });
  });

  await waitFor(() => {
    expect(mockDeleteDatabase.mock.calls).toEqual([[database]]);
  });
  await app.unmount();
});

describe.each(Object.entries(wayBack))('a session that %s', (name, signInAgain) => {
  const profileId = `profile-i that ${name}`;

  it.each([
    { end: { reason: 'refresh_rejected' }, deletes: false },
    { end: { reason: 'profile_erased', erased: { profileId } }, deletes: true },
  ] as const)(
    'opens its local data after $end.reason, and its sign-out is no expiry',
    async ({ end, deletes }) => {
      const { app, database } = await openApp('account-i', profileId);
      mockFetch.mockResolvedValueOnce(Response.json({ id: 'profile-j', subject: 'account-j' }));

      await signInAgain(end, signedIn('account-j', FIRST_TOKEN));

      await waitFor(() => {
        expect(mockScreen.localData?.state).toMatchObject({
          status: 'ready',
          partition: { subject: 'profile-j' },
        });
      });
      expect(mockScreen.auth).toMatchObject({ subject: 'account-j', sessionExpired: false });
      expect(mockScreen.auth?.announcement).toBeUndefined();

      await act(() => mockScreen.auth?.signOut());
      expect(mockScreen.auth).toMatchObject({ sessionExpired: false });
      expect(mockScreen.auth?.announcement).toBeUndefined();
      await waitFor(() => {
        expect(mockScreen.localData?.state.status).toBe('signed-out');
      });
      expect(mockDeleteDatabase.mock.calls).toEqual(deletes ? [[database]] : []);
      await app.unmount();
    },
  );
});
