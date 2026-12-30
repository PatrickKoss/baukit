// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { OidcError } from '@baukit/auth-web';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import type { LocalDataState } from './local-data';
import type { SignInPort } from './sign-in/port';

const mocks = vi.hoisted(() => ({
  signedIn: false,
  finishing: false,
  localData: undefined as LocalDataState | undefined,
  currentUser: vi.fn(),
  listItems: vi.fn(),
  session: vi.fn(),
  handleCallback: vi.fn<() => Promise<boolean>>(),
  signIn: vi.fn<SignInPort['signIn']>(),
  signOut: vi.fn<SignInPort['signOut']>(),
}));
vi.mock('./api', () => ({
  currentUser: mocks.currentUser,
  listItems: mocks.listItems,
  apiFetch: () => Promise.reject(new Error('offline')),
  telemetry: { captureError: () => Promise.resolve() },
}));
vi.mock('./auth', () => ({
  authClient: {
    providerLabel: 'local Keycloak',
    hasSession: () => mocks.signedIn,
    hasCallback: () => mocks.finishing,
    opensRegistration: () => false,
    handleCallback: mocks.handleCallback,
    accessToken: () => Promise.resolve(undefined),
    session: mocks.session,
    signIn: mocks.signIn,
    signOut: mocks.signOut,
    subscribeSessionExpired: () => () => undefined,
  },
}));
vi.mock('./local-data', async (importOriginal) => {
  const { useAuthenticatedLocalData } = await importOriginal<typeof import('./local-data')>();
  return {
    useAuthenticatedLocalData: (...session: Parameters<typeof useAuthenticatedLocalData>) => {
      const localData = useAuthenticatedLocalData(...session);
      return { ...localData, state: mocks.localData ?? localData.state };
    },
  };
});
vi.mock('./accessible-dialog', () => ({ AccessibleDialogExample: () => null }));

import { App } from './App';
import { PRODUCT_NAME } from './product';
import { forgetSignInRefusal } from './sign-in-refusal';
import { untranslated } from './test-untranslated';
import { APP_VERSION } from './version';

const ITEM_ID = '5d9f0d62-8f0e-4d53-9c39-0f6d3f6f1a11';
const NAMES = [
  PRODUCT_NAME,
  ITEM_ID,
  `Version ${APP_VERSION}`,
  'English',
  'Deutsch',
  'System',
  'Pink',
  'Orange',
];

const settled = () =>
  act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });

async function openApp(address = '/') {
  window.history.replaceState(null, '', address);
  render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <App />
    </QueryClientProvider>,
  );
  await settled();
}

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  vi.clearAllMocks();
  forgetSignInRefusal();
  mocks.signedIn = true;
  mocks.finishing = false;
  mocks.localData = undefined;
  mocks.currentUser.mockResolvedValue({ id: 'PROFILE-1', subject: 'ALICE' });
  mocks.listItems.mockResolvedValue([]);
  mocks.session.mockResolvedValue({ subject: 'ALICE', organization: { id: 'ORG-1' } });
  mocks.handleCallback.mockResolvedValue(false);
  mocks.signIn.mockResolvedValue(undefined);
  mocks.signOut.mockResolvedValue(true);
});
afterEach(cleanup);

it('translates the page before the sign-in', async () => {
  mocks.signedIn = false;
  await openApp();
  expect(await screen.findByRole('button', { name: 'Sign in with local Keycloak' })).toBeDefined();
  expect(untranslated(NAMES)).toEqual([]);
});

it('translates the page while a sign-in finishes', async () => {
  mocks.finishing = true;
  mocks.handleCallback.mockReturnValue(new Promise(() => undefined));
  await openApp();
  expect(untranslated(NAMES)).toEqual([]);
});

it.each([
  'discovery_failed',
  'refresh_failed',
  'token_exchange_failed',
  'authorization_failed',
] as const)('translates a sign-in that ended with %s', async (code) => {
  mocks.signedIn = false;
  mocks.handleCallback.mockRejectedValue(new OidcError(code));
  await openApp();
  expect(screen.getAllByRole('alert')).not.toEqual([]);
  expect(untranslated(NAMES)).toEqual([]);
});

it('translates a sign-in page that does not open', async () => {
  mocks.signedIn = false;
  mocks.signIn.mockRejectedValue(new Error('blocked'));
  await openApp();
  fireEvent.click(screen.getByRole('button', { name: 'Sign in with local Keycloak' }));
  await settled();
  expect((await screen.findByRole('alert')).textContent).toBe('Could not open sign-in. Try again.');
  expect(untranslated(NAMES)).toEqual([]);
});

it('translates the signed-in page without items', async () => {
  await openApp();
  expect(await screen.findByText('No items yet.')).toBeDefined();
  expect(await screen.findByText('Organization ORG-1')).toBeDefined();
  expect(untranslated(NAMES)).toEqual([]);
});

it('translates the page while the user and the items load', async () => {
  mocks.currentUser.mockReturnValue(new Promise(() => undefined));
  await openApp();
  expect(untranslated(NAMES)).toEqual([]);
  cleanup();

  mocks.currentUser.mockResolvedValue({ id: 'PROFILE-1', subject: 'ALICE' });
  mocks.listItems.mockReturnValue(new Promise(() => undefined));
  await openApp();
  expect(await screen.findByText('Loading items…')).toBeDefined();
  expect(untranslated(NAMES)).toEqual([]);
});

it('translates failed loads of the items and of the user', async () => {
  mocks.listItems.mockRejectedValue(new Error('offline'));
  await openApp();
  expect(await screen.findByText('Could not load the items.')).toBeDefined();
  expect(untranslated(NAMES)).toEqual([]);
  cleanup();

  mocks.currentUser.mockRejectedValue(new Error('offline'));
  await openApp();
  expect(await screen.findByText(/You are still signed in/u)).toBeDefined();
  expect(untranslated(NAMES)).toEqual([]);
});

const LOCAL_DATA_STATES: readonly LocalDataState[] = [
  { status: 'initializing', subject: 'PROFILE-1' },
  { status: 'blocked', reason: 'initialization-failed', error: new Error('blocked') },
  { status: 'blocked', reason: 'identity-mismatch', error: new Error('blocked') },
  {
    status: 'blocked',
    reason: 'unfinished-erasure-failed',
    subject: 'PROFILE-1',
    error: new Error('blocked'),
  },
];

it('translates the page while the local data opens and when it is blocked', async () => {
  for (const localData of LOCAL_DATA_STATES) {
    mocks.localData = localData;
    await openApp();
    expect(untranslated(NAMES)).toEqual([]);
    cleanup();
  }
});

it('translates every state of the item page', async () => {
  mocks.listItems.mockResolvedValue([{ id: ITEM_ID, name: 'ITEM' }]);
  await openApp(`/?item=${ITEM_ID}`);
  expect(await screen.findByRole('heading', { name: 'Item detail' })).toBeDefined();
  expect(untranslated(NAMES)).toEqual([]);
  cleanup();

  await openApp('/?item=unknown');
  expect(await screen.findByText('Invalid link')).toBeDefined();
  expect(untranslated(NAMES)).toEqual([]);
});

it.each(['settings', 'delete-profile'])('translates the page %s', async (page) => {
  await openApp(`/?page=${page}`);
  expect(untranslated(NAMES)).toEqual([]);
});
