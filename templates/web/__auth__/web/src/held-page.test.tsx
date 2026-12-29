// @vitest-environment jsdom

import type { ReactElement } from 'react';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { OidcError, type SessionExpiredEvent, type SessionExpiredReason } from '@baukit/auth-web';
import { useHeldParams } from '@baukit/navigation';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import type { SignInPort } from './sign-in/port';

const CODE = 'one-time-code';
const LINK = `/?item=item-1&invite=${CODE}`;

type ExpiredListener = (event: SessionExpiredEvent) => void;
type SignInOptions = Parameters<SignInPort['signIn']>[0];

const browser = vi.hoisted(() => ({
  signedIn: false,
  answer: undefined as 'accepted' | 'refused' | undefined,
  returnRoute: undefined as string | undefined,
  signIns: [] as unknown[],
  listeners: new Set<ExpiredListener>(),
}));

vi.mock('./auth', () => ({
  authClient: {
    providerLabel: 'local Keycloak',
    hasSession: () => browser.signedIn,
    hasCallback: () => browser.answer !== undefined,
    opensRegistration: () => false,
    handleCallback: () => {
      const { answer } = browser;
      if (answer === undefined) return Promise.resolve(false);
      browser.answer = undefined;
      window.history.replaceState(null, '', '/');
      if (answer === 'refused') return Promise.reject(new OidcError('token_exchange_failed'));
      browser.signedIn = true;
      return Promise.resolve(true);
    },
    takeReturnRoute: () => {
      const { returnRoute } = browser;
      browser.returnRoute = undefined;
      return returnRoute;
    },
    accessToken: () => Promise.resolve(undefined),
    session: () => Promise.resolve(undefined),
    signIn: (options: SignInOptions) => {
      browser.signIns.push(options);
      return Promise.resolve();
    },
    signOut: () => Promise.resolve(true),
    subscribeSessionExpired: (listener: ExpiredListener) => {
      browser.listeners.add(listener);
      return () => browser.listeners.delete(listener);
    },
  },
}));
vi.mock('./api', () => ({
  currentUser: () => Promise.resolve({ id: 'alice-profile', subject: 'alice' }),
  listItems: () => Promise.resolve([]),
  apiFetch: () => Promise.reject(new Error('offline')),
  telemetry: { captureError: () => Promise.resolve() },
}));
vi.mock('./routes', async (importOriginal) => {
  const { createHeldRouteGuard } = await import('@baukit/navigation');
  return {
    ...(await importOriginal<typeof import('./routes')>()),
    parseHeldPage: createHeldRouteGuard(['/'], {
      storage: {},
      keepQuery: { '/': ['item'] },
      secretQuery: { '/': ['invite'] },
    }),
  };
});

import { App } from './App';
import { SIGN_IN } from './product';

const redeem = vi.fn<(code: string) => void>();

/** What a product adds to the page of the link. */
function Invitation(): ReactElement | null {
  const code = useHeldParams('/')?.['invite'];
  if (code === undefined) return null;
  return (
    <button
      type="button"
      onClick={() => {
        redeem(code);
      }}
    >
      Accept invitation
    </button>
  );
}

const settled = () =>
  act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });

const address = () => window.location.href.slice(window.location.origin.length);

async function openPage(link: string) {
  cleanup();
  window.history.replaceState(null, '', link);
  render(
    <QueryClientProvider client={new QueryClient()}>
      <App />
      <Invitation />
    </QueryClientProvider>,
  );
  await settled();
}

async function pressSignIn(name = 'Sign in with local Keycloak') {
  fireEvent.click(screen.getByRole('button', { name }));
  await settled();
}

async function returnFromProvider(
  returnRoute?: string,
  answer: 'accepted' | 'refused' = 'accepted',
) {
  browser.answer = answer;
  browser.returnRoute = returnRoute;
  await openPage('/?code=answer&state=request');
}

async function endSession(reason: SessionExpiredReason) {
  browser.signedIn = reason === 'account_changed';
  act(() => {
    for (const listener of browser.listeners) listener({ type: 'session-expired', reason });
  });
  await settled();
}

const invitation = () => screen.queryByRole('button', { name: 'Accept invitation' });

beforeEach(() => {
  SIGN_IN.openRegistration = false;
  localStorage.clear();
  sessionStorage.clear();
  redeem.mockClear();
  Object.assign(browser, { signedIn: false, answer: undefined, returnRoute: undefined });
  browser.signIns.length = 0;
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it('gives the code only to the sign-in client, and redeems it after a press', async () => {
  const stored = vi.spyOn(Storage.prototype, 'setItem');
  const opened = vi.spyOn(window.history, 'replaceState');
  await openPage(LINK);
  opened.mockClear();
  await pressSignIn();
  expect(browser.signIns).toEqual([{ entry: 'login', returnRoute: LINK }]);

  await returnFromProvider(LINK);
  expect(address()).toBe('/?item=item-1');
  expect(redeem).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole('button', { name: 'Accept invitation' }));

  expect(redeem).toHaveBeenCalledExactlyOnceWith(CODE);
  expect(JSON.stringify([stored.mock.calls, opened.mock.calls])).not.toContain(CODE);
});

it('keeps the page also for a new account', async () => {
  SIGN_IN.openRegistration = true;
  await openPage(LINK);
  await pressSignIn('Create account');

  expect(browser.signIns).toEqual([{ entry: 'register', returnRoute: LINK }]);
});

it.each([
  'https://evil.example/?invite=x',
  '//evil.example/?invite=x',
  '/missing?invite=x',
  '/?item=item-2',
  undefined,
])('opens the start page for the return route %s', async (returnRoute) => {
  await returnFromProvider(returnRoute);

  expect(address()).toBe('/');
  expect(invitation()).toBeNull();
});

it('lets the client bring the page back after a sign-in that stopped', async () => {
  await openPage(LINK);
  await pressSignIn();
  await returnFromProvider(undefined, 'refused');
  expect(address()).toBe('/');
  await pressSignIn();

  expect(browser.signIns.at(-1)).toEqual({ entry: 'login' });
});

it('forgets the page of a stopped sign-in when the person signs in from another one', async () => {
  await openPage('/?item=item-2');
  await pressSignIn();

  expect(browser.signIns).toEqual([{ entry: 'login', returnRoute: null }]);
});

it('does not keep the page when the session expired on it', async () => {
  browser.signedIn = true;
  await openPage(LINK);
  await endSession('refresh_rejected');
  await pressSignIn();

  expect(browser.signIns).toEqual([{ entry: 'login', returnRoute: null }]);
  expect(JSON.stringify(sessionStorage)).not.toContain(CODE);
});

it.each(['signed_out', 'account_changed'] as const)(
  'takes the code from the page after %s',
  async (reason) => {
    await returnFromProvider(LINK);
    expect(invitation()).not.toBeNull();
    await endSession(reason);

    expect(invitation()).toBeNull();
  },
);
