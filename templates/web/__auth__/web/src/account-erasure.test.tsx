// @vitest-environment jsdom

import { QueryClient } from '@tanstack/react-query';
import { unverifiedTokenAccount } from '@baukit/api-runtime';
import { fakeAccessToken } from '@baukit/api-runtime/testing';
import type { ProfileErasureClient } from '@baukit/api-runtime/erasure';
import type { ClearSessionOptions, SessionExpiredEvent } from '@baukit/auth-web';
import { accountLeftovers } from '@baukit/data-contracts/testing';
import { act, cleanup, renderHook, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

type ExpiredListener = (event: SessionExpiredEvent) => void;

const mocks = vi.hoisted(() => ({
  token: undefined as string | undefined,
  listeners: new Set<ExpiredListener>(),
  fetch: vi.fn<() => Promise<Response>>(),
  callback: undefined as Promise<boolean> | undefined,
}));

vi.mock('./auth', () => ({
  authClient: {
    providerLabel: 'local Keycloak',
    hasSession: () => mocks.token !== undefined,
    hasCallback: () => mocks.callback !== undefined,
    opensRegistration: () => false,
    handleCallback: () => mocks.callback ?? Promise.resolve(false),
    accessToken: () => Promise.resolve(mocks.token),
    session: () => Promise.resolve(undefined),
    signIn: () => Promise.resolve(),
    signOut: async ({ onSignedOut }: { readonly onSignedOut?: () => Promise<void> } = {}) => {
      mocks.token = undefined;
      await onSignedOut?.();
      return true;
    },
    subscribeSessionExpired: (listener: ExpiredListener) => {
      mocks.listeners.add(listener);
      return () => mocks.listeners.delete(listener);
    },
    clearSession: ({ erased }: ClearSessionOptions) => {
      mocks.token = undefined;
      const event = { type: 'session-expired', reason: 'profile_erased' } as const;
      for (const listener of mocks.listeners) {
        listener(erased === undefined ? event : { ...event, erased });
      }
    },
  },
}));
vi.mock('./authenticated-api', async (importActual) => {
  const actual = await importActual<typeof import('./authenticated-api')>();
  return {
    ...actual,
    createAuthenticatedApiRuntime: (
      options: Parameters<typeof actual.createAuthenticatedApiRuntime>[0],
    ) => actual.createAuthenticatedApiRuntime({ ...options, fetch: () => mocks.fetch() }),
  };
});

import { listItems } from './api';
import { useAuthSession } from './auth-session';
import { accountConsent } from './consent';
import { createDeleteProfileClient, deleteProfile } from './delete-profile';
import { PRODUCT_NAME } from './product';
import { suiteConnectionStorage } from './suite-connection';

const FIRST_TOKEN = 1_000;
const RENEWED_TOKEN = 2_000;

const STARTED_CONNECTION = {
  stateNonce: 'nonce',
  returnUrl: 'https://product.example/suite/linked',
  createdAt: Date.now(),
};

function tokenOf(subject: string, iat: number): string {
  return fakeAccessToken({ sub: subject, sid: `session-of-${subject}`, iat });
}

function storedRegistry(): string {
  const key = Object.keys(localStorage).find((name) => name.endsWith(':local-data-registry:v1'));
  return localStorage.getItem(key ?? '') ?? '';
}

/** What may stay after an erasure. Add a key here only when it belongs to the browser. */
const DEVICE_KEYS = [
  `${PRODUCT_NAME}:local-data-registry:v1`,
  `${PRODUCT_NAME}:account-consent:v1`,
  /^@baukit\/analytics-core:/u,
];

function leftovers() {
  return accountLeftovers({
    stores: { localStorage, sessionStorage },
    account: ['profile-a', 'account-a'],
    deviceKeys: DEVICE_KEYS,
  });
}

/** Leaves a refusal of analytics that the server did not take. */
async function refuseAnalytics(profileId: string) {
  mocks.fetch.mockResolvedValueOnce(Response.json({ policyVersion: '1', consents: [] }));
  await accountConsent.follow({ status: 'account', id: profileId });
  mocks.fetch.mockRejectedValueOnce(new TypeError('connection lost'));
  await accountConsent.choose('denied');
}

function startApp() {
  const queryClient = new QueryClient();
  return renderHook(() => useAuthSession(queryClient));
}

/** Signs in and confirms the profile. */
async function openApp(subject: string, profileId: string) {
  mocks.token = tokenOf(subject, FIRST_TOKEN);
  mocks.fetch.mockResolvedValueOnce(Response.json({ id: profileId, subject }));
  const app = startApp();
  await waitFor(() => {
    expect(app.result.current.partition?.subject).toBe(profileId);
  });
  return app;
}

async function visitAndSignOut(subject: string, profileId: string) {
  const app = await openApp(subject, profileId);
  await act(() => app.result.current.signOut());
  app.unmount();
}

function profileErased(): Response {
  const error = { code: 'profile_erased', message: 'erased', requestId: 'request', details: {} };
  return Response.json({ error }, { status: 401 });
}

/** Sends a request of the signed-in account. `refuse` answers that its profile is erased. */
async function openRequest() {
  const sent = mocks.fetch.mock.calls.length;
  let answer: (response: Response) => void = () => undefined;
  mocks.fetch.mockReturnValueOnce(
    new Promise((resolve) => {
      answer = resolve;
    }),
  );
  const items = listItems();
  await waitFor(() => {
    expect(mocks.fetch).toHaveBeenCalledTimes(sent + 1);
  });
  return {
    refuse: async () => {
      answer(profileErased());
      await expect(items).rejects.toMatchObject({ code: 'profile_erased' });
    },
  };
}

async function startWithErasedProfile(subject: string) {
  mocks.token = tokenOf(subject, RENEWED_TOKEN);
  mocks.fetch.mockResolvedValueOnce(profileErased());
  const app = startApp();
  await waitFor(() => {
    expect(app.result.current.sessionExpiredReason).toBe('profile_erased');
    expect(app.result.current.localData.state.status).toBe('signed-out');
  });
}

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  mocks.callback = undefined;
});
afterEach(cleanup);

it('erases the data of an account whose profile is gone when the app starts again', async () => {
  await visitAndSignOut('account-b', 'profile-b');
  const app = await openApp('account-a', 'profile-a');
  app.unmount();

  await startWithErasedProfile('account-a');

  await waitFor(() => {
    expect(storedRegistry()).not.toContain('profile-a');
  });
  expect(storedRegistry()).toContain('profile-b');
});

it('erases the data when only the renewal of the session tells that the account is gone', async () => {
  await visitAndSignOut('account-b', 'profile-b');
  const closed = await openApp('account-a', 'profile-a');
  closed.unmount();
  mocks.fetch.mockReturnValueOnce(new Promise(() => undefined));
  const app = startApp();
  const account = unverifiedTokenAccount(tokenOf('account-a', FIRST_TOKEN));

  act(() => {
    mocks.token = undefined;
    for (const listener of mocks.listeners) {
      listener({ type: 'session-expired', reason: 'profile_erased', erased: { account } });
    }
  });

  await waitFor(() => {
    expect(storedRegistry()).not.toContain('profile-a');
  });
  expect(app.result.current.authenticated).toBe(false);
  expect(storedRegistry()).toContain('profile-b');
});

it('erases an account that another tab reports while this tab finishes a sign-in', async () => {
  await visitAndSignOut('account-a', 'profile-a');
  let finishSignIn: (handled: boolean) => void = () => undefined;
  mocks.callback = new Promise((resolve) => {
    finishSignIn = resolve;
  });
  const app = startApp();
  const account = unverifiedTokenAccount(tokenOf('account-a', RENEWED_TOKEN));

  await act(async () => {
    for (const listener of mocks.listeners) {
      listener({ type: 'session-expired', reason: 'profile_erased', erased: { account } });
    }
    mocks.token = tokenOf('account-b', RENEWED_TOKEN);
    mocks.fetch.mockResolvedValueOnce(Response.json({ id: 'profile-b', subject: 'account-b' }));
    finishSignIn(true);
    await mocks.callback;
  });

  await waitFor(() => {
    expect(app.result.current.partition?.subject).toBe('profile-b');
    expect(storedRegistry()).not.toContain('profile-a');
  });
  expect(storedRegistry()).toContain('profile-b');
});

it('erases an account whose refusal arrives while the next one is signed in', async () => {
  await suiteConnectionStorage('profile-a').save(STARTED_CONNECTION);
  await suiteConnectionStorage('profile-b').save(STARTED_CONNECTION);
  const app = await openApp('account-a', 'profile-a');
  const requests = [await openRequest(), await openRequest()];
  mocks.token = tokenOf('account-b', FIRST_TOKEN);
  mocks.fetch.mockResolvedValueOnce(Response.json({ id: 'profile-b', subject: 'account-b' }));
  act(() => {
    for (const listener of mocks.listeners) {
      listener({ type: 'session-expired', reason: 'account_changed' });
    }
  });
  await waitFor(() => {
    expect(app.result.current.partition?.subject).toBe('profile-b');
  });
  const { partition } = app.result.current;

  await act(async () => {
    for (const { refuse } of requests) await refuse();
  });

  await waitFor(() => {
    expect(storedRegistry()).not.toContain('profile-a');
  });
  expect(await suiteConnectionStorage('profile-a').load()).toBeNull();
  expect(storedRegistry()).toContain('profile-b');
  expect(await suiteConnectionStorage('profile-b').load()).toEqual(STARTED_CONNECTION);
  expect(mocks.token).toBe(tokenOf('account-b', FIRST_TOKEN));
  expect(app.result.current.partition).toBe(partition);
});

it('erases an account whose refusal arrives after its sign-out', async () => {
  const app = await openApp('account-a', 'profile-a');
  const { refuse } = await openRequest();
  await act(() => app.result.current.signOut());

  await act(refuse);

  await waitFor(() => {
    expect(storedRegistry()).not.toContain('profile-a');
  });
  expect(app.result.current.sessionExpiredReason).toBeUndefined();
});

it('keeps all data when the erased account never used this browser', async () => {
  await visitAndSignOut('account-a', 'profile-a');
  await visitAndSignOut('account-b', 'profile-b');

  await startWithErasedProfile('account-c');

  expect(storedRegistry()).toContain('profile-a');
  expect(storedRegistry()).toContain('profile-b');
});

it('deletes only the started suite connection of the account that is gone', async () => {
  await suiteConnectionStorage('profile-a').save(STARTED_CONNECTION);
  await suiteConnectionStorage('profile-b').save(STARTED_CONNECTION);
  const app = await openApp('account-a', 'profile-a');
  app.unmount();

  await startWithErasedProfile('account-a');

  await waitFor(async () => {
    expect(await suiteConnectionStorage('profile-a').load()).toBeNull();
  });
  expect(sessionStorage).toHaveLength(1);
  expect(await suiteConnectionStorage('profile-b').load()).toEqual(STARTED_CONNECTION);
});

it('keeps a started suite connection after a sign-out', async () => {
  await suiteConnectionStorage('profile-a').save(STARTED_CONNECTION);
  await visitAndSignOut('account-a', 'profile-a');
  expect(await suiteConnectionStorage('profile-a').load()).toEqual(STARTED_CONNECTION);
});

it('deletes a started suite connection when a deletion succeeds after an outage', async () => {
  const app = await openApp('account-a', 'profile-a');
  await suiteConnectionStorage('profile-a').save(STARTED_CONNECTION);
  const erase = vi
    .fn<ProfileErasureClient['erase']>()
    .mockRejectedValueOnce(new TypeError('connection lost'))
    .mockResolvedValueOnce({
      status: 'completed',
      operationId: 'operation',
      completedAt: '2026-01-01T00:00:00Z',
    });
  const deleteAccount = () =>
    act(() =>
      deleteProfile({
        profileId: 'profile-a',
        client: { erase, poll: () => Promise.reject(new Error('not polled')) },
        eraseLocalPartition: () => app.result.current.localData.erase('profile-a'),
        onSignedOut: () => undefined,
      }),
    );

  expect((await deleteAccount()).status).toBe('server-failure');
  expect(await suiteConnectionStorage('profile-a').load()).toEqual(STARTED_CONNECTION);
  expect((await deleteAccount()).status).toBe('erased');
  expect(sessionStorage).toHaveLength(0);
});

it('leaves nothing when the answer to a deletion was lost and the next start hears of it', async () => {
  const app = await openApp('account-a', 'profile-a');
  await suiteConnectionStorage('profile-a').save(STARTED_CONNECTION);
  await refuseAnalytics('profile-a');
  vi.stubGlobal('fetch', () => Promise.reject(new TypeError('connection lost')));
  const { status } = await deleteProfile({
    profileId: 'profile-a',
    client: await createDeleteProfileClient('profile-a'),
    eraseLocalPartition: () => app.result.current.localData.erase('profile-a'),
    onSignedOut: () => undefined,
  });
  vi.unstubAllGlobals();
  app.unmount();
  expect(status).toBe('ambiguous');
  expect((await leftovers()).map(({ key }) => key)).toHaveLength(5);

  await startWithErasedProfile('account-a');
  await accountConsent.follow({ status: 'visitor' });

  await waitFor(async () => {
    expect(await leftovers()).toEqual([]);
  });
});
