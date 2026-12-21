// @vitest-environment jsdom

import { QueryClient } from '@tanstack/react-query';
import type { ClearSessionOptions, SessionExpiredEvent } from '@baukit/auth-web';
import { act, cleanup, renderHook, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

type ExpiredListener = (event: SessionExpiredEvent) => void;

const mocks = vi.hoisted(() => ({
  token: undefined as string | undefined,
  listeners: new Set<ExpiredListener>(),
  fetch: vi.fn<() => Promise<Response>>(),
}));

vi.mock('./auth', () => ({
  authClient: {
    providerLabel: 'local Keycloak',
    hasSession: () => mocks.token !== undefined,
    hasCallback: () => false,
    handleCallback: () => Promise.resolve(false),
    accessToken: () => Promise.resolve(mocks.token),
    session: () => Promise.resolve(undefined),
    signIn: () => Promise.resolve(),
    signOut: () => {
      mocks.token = undefined;
      return Promise.resolve(true);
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

import { useAuthSession } from './auth-session';

const FIRST_TOKEN = 1_000;
const RENEWED_TOKEN = 2_000;

function tokenOf(subject: string, iat: number): string {
  const account = { iss: 'https://id.example.test', sub: subject, sid: `session-of-${subject}` };
  const claims = btoa(JSON.stringify({ ...account, iat }));
  return `header.${claims.replace(/=+$/u, '')}.signature-of-${subject}-${String(iat)}`;
}

function storedRegistry(): string {
  const key = Object.keys(localStorage).find((name) => name.endsWith(':local-data-registry:v1'));
  return localStorage.getItem(key ?? '') ?? '';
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

async function startWithErasedProfile(subject: string) {
  mocks.token = tokenOf(subject, RENEWED_TOKEN);
  const error = { code: 'profile_erased', message: 'erased', requestId: 'request', details: {} };
  mocks.fetch.mockResolvedValueOnce(Response.json({ error }, { status: 401 }));
  const app = startApp();
  await waitFor(() => {
    expect(app.result.current.sessionExpiredReason).toBe('profile_erased');
    expect(app.result.current.localData.state.status).toBe('signed-out');
  });
}

beforeEach(() => {
  localStorage.clear();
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

it('keeps all data when the erased account never used this browser', async () => {
  await visitAndSignOut('account-a', 'profile-a');
  await visitAndSignOut('account-b', 'profile-b');

  await startWithErasedProfile('account-c');

  expect(storedRegistry()).toContain('profile-a');
  expect(storedRegistry()).toContain('profile-b');
});
