{% if context.pwa and not context.web %}import type { PropsWithChildren } from 'react';
import { Text } from 'react-native';
import { act, fireEvent, screen, waitFor } from '@testing-library/react-native';
import { Slot, useRootNavigationState } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';
import { OidcError } from '@baukit/auth-web';

import type { BrowserProviderClient } from './sign-in/browser-client';

type ExpiredListener = Parameters<BrowserProviderClient['subscribeSessionExpired']>[0];

const mockTokenOf = (sub: string) => {
  const claims = { sub, exp: Math.floor(Date.now() / 1000) + 300 };
  return `header.${btoa(JSON.stringify(claims)).replace(/=+$/u, '')}.signature`;
};

/** The sign-in of the browser, which all tabs share. */
const mockBrowser = {
  account: 'ada',
  answer: (): Promise<void> => Promise.resolve(),
  listeners: new Set<ExpiredListener>(),
};
function mockCreateClient() {
  const { browserSignInClient } = jest.requireActual<typeof import('./sign-in/browser-client')>(
    './sign-in/browser-client',
  );
  return browserSignInClient(() => ({
    account: () => ({ subject: mockBrowser.account }),
    accessToken: async () => {
      const { account } = mockBrowser;
      await mockBrowser.answer();
      return mockTokenOf(account);
    },
    handleCallback: () => Promise.resolve(false),
    subscribeSessionExpired: (listener) => {
      mockBrowser.listeners.add(listener);
      return () => mockBrowser.listeners.delete(listener);
    },
    login: () => Promise.resolve(),
    logout: () => Promise.resolve(true),
    clearSession: () => undefined,
  }));
}
{% if context.auth_oidc %}jest.mock('expo-auth-session', () => ({ makeRedirectUri: () => 'product://oauth' }));
jest.mock('expo-crypto', () => ({ getRandomBytesAsync: jest.fn() }));
jest.mock('@baukit/auth-native/expo', () => ({
  completeExpoAuthSession: jest.fn(),
  createExpoOidcClient: () => mockCreateClient(),
}));
{% else %}jest.mock('./sign-in/local', () => ({
  signInAdapter: { providerLabel: 'Provider', client: mockCreateClient() },
}));
{% endif %}jest.mock('expo-network', () => ({
  addNetworkStateListener: () => ({ remove: () => undefined }),
  getNetworkStateAsync: () => Promise.resolve({ isConnected: true }),
}));
jest.mock('./api', () => ({
  currentUser: () =>
    Promise.resolve({ id: `profile-of-${mockBrowser.account}`, subject: mockBrowser.account }),
  telemetry: { captureError: jest.fn() },
}));
jest.mock('./consent', () => ({ useAccountConsent: jest.fn() }));
jest.mock('./local-data', () => {
  const { Text: LocalData } = jest.requireActual<typeof import('react-native')>('react-native');
  return {
    AuthenticatedLocalDataProvider: ({
      children,
      profileId,
    }: PropsWithChildren<{ readonly profileId?: string }>) => (
      <>
        <LocalData testID="local-data">{profileId ?? 'closed'}</LocalData>
        {children}
      </>
    ),
  };
});
jest.mock('./app-shell', () => ({
  AppShell: ({ children }: PropsWithChildren) => children,
  useAppPreferences: () => ({ resetPreferenceIdentity: jest.fn() }),
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ mode: 'light', theme: theme.createTheme('light') }) };
});

import RootLayout from '../app/_layout';
import AuthLayout from '../app/(auth)/_layout';
import SignInScreen from '../app/(auth)/sign-in';
import { useAuth } from './auth';
import { initializeI18n } from './localization/i18n';

function AccountPage() {
  return <Text testID="page">{`page of ${useAuth().subject ?? 'nobody'}`}</Text>;
}

function HeldPages() {
  return <Text testID="held">{JSON.stringify(useRootNavigationState())}</Text>;
}

function SignInPage() {
  return (
    <>
      <SignInScreen />
      <HeldPages />
    </>
  );
}

const app = {
  _layout: RootLayout,
  '(auth)/_layout': AuthLayout,
  '(auth)/sign-in': SignInPage,
  '(tabs)/_layout': Slot,
  '(tabs)/index': AccountPage,
  '(tabs)/settings': AccountPage,
};
const OUTAGE = new OidcError('refresh_failed', { retryable: true });
const UNCONFIRMED =
  'The server cannot be reached. You stay signed in, and the app keeps trying by itself.';

async function changeAccountInAnotherTab(account: string): Promise<void> {
  await act(() => {
    mockBrowser.account = account;
    for (const listener of mockBrowser.listeners) {
      listener({ type: 'session-expired', reason: 'account_changed' });
    }
  });
}

beforeEach(async () => {
  await initializeI18n('en');
  mockBrowser.account = 'ada';
  mockBrowser.answer = () => Promise.resolve();
  await renderRouter(app, { initialUrl: '/settings?from=ada' });
  await waitFor(() => {
    expect(screen.getByTestId('local-data')).toHaveTextContent('profile-of-ada');
  });
  expect(screen.getByTestId('page')).toHaveTextContent('page of ada');
});

function expectNothingOfAda(): void {
  expect(screen.queryByTestId('page')).toBeNull();
  expect(screen.getByTestId('local-data')).toHaveTextContent('closed');
  expect(screen.getByTestId('held')).not.toHaveTextContent(/ada/u);
}

it('offers a retry when another tab changes the account during an outage', async () => {
  mockBrowser.answer = () => Promise.reject(OUTAGE);
  await changeAccountInAnotherTab('bob');

  expect(screen.getByRole('alert')).toHaveTextContent(UNCONFIRMED);
  expectNothingOfAda();

  mockBrowser.answer = () => Promise.resolve();
  await fireEvent.press(screen.getByRole('button', { name: 'Try again' }));

  await waitFor(() => {
    expect(screen.getByTestId('local-data')).toHaveTextContent('profile-of-bob');
  });
  expect(screen.getByTestId('page')).toHaveTextContent('page of bob');
});

it('offers no sign-in while the session of the next account loads', async () => {
  let fail: (cause: Error) => void = () => undefined;
  mockBrowser.answer = () =>
    new Promise((_resolve, reject) => {
      fail = reject;
    });
  await changeAccountInAnotherTab('bob');

  expect(screen.getByRole('button', { name: 'Preparing sign in...' })).toBeDisabled();
  expectNothingOfAda();

  await act(() => {
    fail(OUTAGE);
  });
  expect(screen.getByRole('alert')).toHaveTextContent(UNCONFIRMED);
});
{% endif %}