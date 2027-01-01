// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { OidcError, type SessionExpiredEvent, type SessionExpiredReason } from '@baukit/auth-web';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

type ExpiredListener = (event: SessionExpiredEvent) => void;

const browser = vi.hoisted(() => ({
  signedIn: false,
  answer: undefined as 'accepted' | 'refused' | undefined,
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
    accessToken: () => Promise.resolve(undefined),
    session: () => Promise.resolve(undefined),
    signIn: () => Promise.resolve(),
    signOut: async ({ onSignedOut }: { readonly onSignedOut: () => Promise<void> }) => {
      browser.signedIn = false;
      await onSignedOut();
      return true;
    },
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

import { App } from './App';

const settled = () =>
  act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });

const address = () => window.location.href.slice(window.location.origin.length);

/** Loads the page anew. Only the address and the storage of the browser stay. */
async function openPage(link: string) {
  cleanup();
  window.history.replaceState(null, '', link);
  render(
    <QueryClientProvider client={new QueryClient()}>
      <App />
    </QueryClientProvider>,
  );
  await settled();
}

async function pressSignIn() {
  fireEvent.click(screen.getByRole('button', { name: 'Sign in with local Keycloak' }));
  await settled();
}

async function returnFromProvider(answer: 'accepted' | 'refused' = 'accepted') {
  browser.answer = answer;
  await openPage('/?code=one-time&state=request');
}

async function endSession(reason: SessionExpiredReason) {
  browser.signedIn = false;
  act(() => {
    for (const listener of browser.listeners) listener({ type: 'session-expired', reason });
  });
  await settled();
}

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  browser.signedIn = false;
  browser.answer = undefined;
});
afterEach(cleanup);

it('opens the link after the sign-in', async () => {
  await openPage('/?item=item-1');
  await pressSignIn();
  await returnFromProvider();

  expect(address()).toBe('/?item=item-1');
  expect(screen.getByText(/Signed in as alice/u)).toBeTruthy();
});

it('keeps a page once, and only the parameters that the route names', async () => {
  await openPage('/?item=a%2Fb&code=secret#items-title');
  await pressSignIn();
  expect(JSON.stringify(sessionStorage)).not.toContain('secret');
  await returnFromProvider();
  expect(address()).toBe('/?item=a%2Fb');

  await openPage('/');
  expect(address()).toBe('/');
});

it('returns to the page on which the session expired', async () => {
  browser.signedIn = true;
  await openPage('/?item=item-1');
  await endSession('refresh_rejected');
  await pressSignIn();
  await returnFromProvider();

  expect(address()).toBe('/?item=item-1');
});

it.each(['signed_out', 'profile_erased'] as const)(
  'starts the next account on the start page after %s',
  async (reason) => {
    browser.signedIn = true;
    await openPage('/?item=item-1');
    await endSession(reason);
    await pressSignIn();
    await returnFromProvider();

    expect(address()).toBe('/');
  },
);

it('starts the next account on the start page after a sign-out', async () => {
  browser.signedIn = true;
  await openPage('/?item=item-1');
  fireEvent.click(screen.getByRole('button', { name: 'A, Profile' }));
  fireEvent.click(screen.getByRole('menuitem', { name: 'Sign out' }));
  await settled();
  await pressSignIn();
  await returnFromProvider();

  expect(address()).toBe('/');
});

it('shows the page again when the sign-in stopped, and keeps it for the next try', async () => {
  await openPage('/?item=item-1');
  await pressSignIn();
  await returnFromProvider('refused');
  expect(address()).toBe('/?item=item-1');
  expect(screen.getByRole('alert').textContent).toContain('Sign-in did not finish');

  await pressSignIn();
  await returnFromProvider();
  expect(address()).toBe('/?item=item-1');
});

it('stays on a page that the user opened after they left the sign-in', async () => {
  await openPage('/?item=item-1');
  await pressSignIn();
  browser.signedIn = true;
  await openPage('/?item=item-2');

  expect(address()).toBe('/?item=item-2');
});
