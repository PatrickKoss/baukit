// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { OidcError, type AuthorizationFailureReason } from '@baukit/auth-web';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import type { SignInPort } from './sign-in/port';

const browser = vi.hoisted(() => ({
  signedIn: false,
  handleCallback: vi.fn<() => Promise<boolean>>(),
  opensRegistration: false,
  signIn: vi.fn<SignInPort['signIn']>(),
  signOut: vi.fn<SignInPort['signOut']>(),
}));

vi.mock('./auth', () => ({
  authClient: {
    providerLabel: 'local Keycloak',
    hasSession: () => browser.signedIn,
    hasCallback: () => browser.opensRegistration,
    opensRegistration: () => browser.opensRegistration,
    handleCallback: browser.handleCallback,
    accessToken: () => Promise.resolve(undefined),
    session: () => Promise.resolve(undefined),
    signIn: browser.signIn,
    signOut: browser.signOut,
    subscribeSessionExpired: () => () => undefined,
  },
}));
vi.mock('./api', () => ({
  currentUser: () => Promise.resolve({ id: 'alice-profile', subject: 'alice' }),
  listItems: () => Promise.resolve([]),
  apiFetch: () => Promise.reject(new Error('offline')),
  telemetry: { captureError: () => Promise.resolve() },
}));

import { App } from './App';
import { languageChoice } from './localization/language';
import { SIGN_IN } from './product';

const settled = () =>
  act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });

async function openApp() {
  cleanup();
  render(
    <QueryClientProvider client={new QueryClient()}>
      <App />
    </QueryClientProvider>,
  );
  await settled();
}

async function returnRefused(reason: AuthorizationFailureReason) {
  browser.handleCallback.mockRejectedValueOnce(new OidcError('authorization_failed', { reason }));
  await openApp();
}

async function press(name: string) {
  fireEvent.click(screen.getByRole('button', { name }));
  await settled();
}

const alertText = () => screen.getAllByRole('alert').map(({ textContent }) => textContent);
const hasButton = (name: string) => screen.queryByRole('button', { name }) !== null;

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  window.history.replaceState(null, '', '/');
  browser.signedIn = false;
  browser.opensRegistration = false;
  SIGN_IN.openRegistration = true;
  browser.handleCallback.mockReset().mockResolvedValue(false);
  browser.signIn.mockReset().mockResolvedValue();
  browser.signOut.mockReset().mockResolvedValue(true);
});
afterEach(async () => {
  languageChoice.set('system');
  if (hasButton('Continue')) await press('Continue');
  if (hasButton('Sign in again')) await press('Sign in again');
  cleanup();
});

it.each([
  ['already_signed_in', /already signed in.*create a new one/u, 'Continue', 'register'],
  ['access_denied', /declined access/u, 'Sign in again', 'login'],
  ['other', /stopped with an error/u, 'Sign in again', 'login'],
] as const)(
  'says why the provider refused with %s, and offers two ways on',
  async (...expected) => {
    const [reason, text, again, entry] = expected;
    const signOutFirst = {
      register: 'Sign out and create account',
      login: 'Sign out and start over',
    }[entry];
    await returnRefused(reason);

    expect(alertText()).toEqual([expect.stringMatching(text)]);
    await press(signOutFirst);
    expect(browser.signOut).toHaveBeenCalledExactlyOnceWith({
      endIdpSession: 'always',
      thenLogin: { entry },
    });
    expect(browser.signIn).not.toHaveBeenCalled();

    await press(again);
    expect(browser.signIn).toHaveBeenCalledExactlyOnceWith({ entry: 'login' });
    expect(screen.queryByRole('alert')).toBeNull();
  },
);

it('keeps the notice for a new mount of the app', async () => {
  await returnRefused('already_signed_in');
  await openApp();

  expect(alertText()).toEqual([expect.stringMatching(/already signed in/u)]);
  expect(hasButton('Sign out and create account')).toBe(true);
});

it('shows the notice on the settings page, where the person began the sign-in', async () => {
  window.history.replaceState(null, '', '/?page=settings');
  await returnRefused('already_signed_in');

  expect(hasButton('Continue')).toBe(true);
});

it('keeps the notice when the sign-out fails, and opens no form', async () => {
  await returnRefused('already_signed_in');
  browser.signOut.mockRejectedValueOnce(new OidcError('discovery_failed'));
  await press('Sign out and create account');

  expect(alertText()).toEqual([
    expect.stringMatching(/already signed in/u),
    'Signing out did not work. Try again.',
  ]);
  expect(browser.signIn).not.toHaveBeenCalled();

  await press('Sign out and create account');
  expect(browser.signOut).toHaveBeenCalledTimes(2);
  expect(alertText()).toHaveLength(1);
});

it('says nothing to a person who is signed in', async () => {
  browser.signedIn = true;
  await returnRefused('already_signed_in');

  expect(screen.getByText(/Signed in as alice/u)).toBeTruthy();
  expect(screen.queryByText(/already signed in/u)).toBeNull();
  expect(hasButton('Continue')).toBe(false);

  browser.signedIn = false;
  await openApp();
  expect(hasButton('Continue')).toBe(true);
});

it('opens the registration form from the sign-in screen', async () => {
  await openApp();
  await press('Create account');

  expect(browser.signIn).toHaveBeenCalledExactlyOnceWith({ entry: 'register' });
});

it.each([
  ['en', 'Opening registration…', 'Create account'],
  ['de', 'Registrierung wird geöffnet…', 'Konto erstellen'],
] as const)(
  'announces in %s that it opens the form, and offers it again when the page stays',
  async (language, text, createAccount) => {
    languageChoice.set(language);
    browser.opensRegistration = true;
    let stay: (isSignedIn: boolean) => void = vi.fn();
    browser.handleCallback.mockReturnValueOnce(
      new Promise<boolean>((resolve) => {
        stay = resolve;
      }),
    );
    await openApp();

    expect(screen.getByText(text).getAttribute('role')).toBe('status');
    expect(screen.queryByText(/Finishing sign-in|wird abgeschlossen/u)).toBeNull();
    expect(hasButton(createAccount)).toBe(false);

    stay(false);
    await settled();
    expect(screen.queryByText(text)).toBeNull();
    expect(hasButton(createAccount)).toBe(true);
  },
);

it('says that the form could not open, and offers it again', async () => {
  browser.opensRegistration = true;
  browser.handleCallback.mockRejectedValueOnce(new OidcError('discovery_failed'));
  await openApp();

  expect(screen.queryByText('Opening registration…')).toBeNull();
  expect(alertText()).toEqual([expect.stringMatching(/sign-in service did not answer/u)]);
  expect(hasButton('Create account')).toBe(true);
});

it('offers no new account while the registration is closed', async () => {
  SIGN_IN.openRegistration = false;
  await openApp();
  expect(hasButton('Create account')).toBe(false);

  await returnRefused('already_signed_in');
  expect(alertText()).toEqual([expect.stringMatching(/use another one/u)]);
  await press('Sign out and start over');
  expect(browser.signOut).toHaveBeenCalledExactlyOnceWith({
    endIdpSession: 'always',
    thenLogin: { entry: 'login' },
  });
});

it('explains the refusal in German', async () => {
  languageChoice.set('de');
  await returnRefused('already_signed_in');

  expect(alertText()).toEqual([expect.stringMatching(/schon angemeldet/u)]);
  await press('Fortfahren');
  expect(browser.signIn).toHaveBeenCalledExactlyOnceWith({ entry: 'login' });
});
