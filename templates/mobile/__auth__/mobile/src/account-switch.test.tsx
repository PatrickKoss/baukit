import type { PropsWithChildren } from 'react';
import { BackHandler, Platform, Text } from 'react-native';
import { act, screen } from '@testing-library/react-native';
import {
  router,
  useGlobalSearchParams,
  usePathname,
  useRootNavigationState,
  type Href,
} from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import type { ProductAuth } from './auth';

type Session = Pick<ProductAuth, 'accessToken' | 'ready' | 'subject'>;

let mockSession: Session = { ready: true };
const mockListeners = new Set<() => void>();
const mockSubscribe = (listener: () => void) => {
  mockListeners.add(listener);
  return () => mockListeners.delete(listener);
};
jest.mock('./auth', () => ({
  AuthProvider: ({ children }: PropsWithChildren) => children,
  useAuth: () =>
    jest
      .requireActual<typeof import('react')>('react')
      .useSyncExternalStore(mockSubscribe, () => mockSession),
}));
jest.mock('./api', () => ({
  currentUser: () => new Promise(() => undefined),
  telemetry: { captureError: jest.fn() },
}));
jest.mock('./consent', () => ({ useAccountConsent: jest.fn() }));
jest.mock('./local-data', () => ({
  AuthenticatedLocalDataProvider: ({ children }: PropsWithChildren) => children,
}));
jest.mock('./app-shell', () => ({
  AppShell: ({ children }: PropsWithChildren) => children,
  useAppPreferences: () => ({ resetPreferenceIdentity: jest.fn() }),
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

import RootLayout from '../app/_layout';
import AuthLayout from '../app/(auth)/_layout';
import TabLayout from '../app/(tabs)/_layout';
import * as workspace from '../app/(tabs)/workspace/_layout';
import { initializeI18n } from './localization/i18n';

type BackListener = Parameters<typeof BackHandler.addEventListener>[1];

const ADA: Session = { ready: true, accessToken: 'token-of-ada', subject: 'ada' };
const BOB: Session = { ready: true, accessToken: 'token-of-bob', subject: 'bob' };
const SIGNED_OUT: Session = { ready: true };

function Address() {
  const { from } = useGlobalSearchParams();
  return (
    <>
      <Text testID="address">{[usePathname(), from].filter(Boolean).join(' ')}</Text>
      <Text testID="held">{JSON.stringify(useRootNavigationState())}</Text>
    </>
  );
}

const app = {
  _layout: RootLayout,
  '(auth)/_layout': AuthLayout,
  '(auth)/sign-in': Address,
  '(tabs)/_layout': TabLayout,
  '(tabs)/index': Address,
  '(tabs)/workspace/_layout': workspace,
  '(tabs)/workspace/items': Address,
  '(tabs)/workspace/privacy': Address,
  '(tabs)/settings': Address,
  '(tabs)/profile': Address,
{% if context.backend %}  'settings/activity': () => null,
  'settings/permissions': () => null,
{% endif %}};

function expectAddress(address: string): void {
  expect(screen.getByTestId('address')).toHaveTextContent(address);
}

async function setSession(session: Session): Promise<void> {
  await act(() => {
    mockSession = session;
    for (const listener of mockListeners) listener();
  });
}

async function open(href: Href, address: string): Promise<void> {
  await act(() => {
    router.navigate(href);
  });
  expectAddress(address);
}

/** Stands in for the Back button of Android. The newest listener decides first. */
function installBackButton(): () => Promise<boolean> {
  const event = { type: 'hardwareBackPress', timeStamp: 0 };
  const listeners = new Set<BackListener>();
  jest.spyOn(BackHandler, 'addEventListener').mockImplementation((_event, listener) => {
    listeners.add(listener);
    return { remove: () => listeners.delete(listener) };
  });
  return async () => {
    let handled = false;
    await act(() => {
      handled = [...listeners].reverse().some((listener) => listener(event) === true);
    });
    return handled;
  };
}

let pressBack: () => Promise<boolean>;

beforeEach(async () => {
  await initializeI18n('en');
  jest.replaceProperty(Platform, 'OS', 'android');
  pressBack = installBackButton();
  mockSession = ADA;
  await renderRouter(app, { initialUrl: '/' });
  await open('/workspace/items', '/workspace/items');
  await open('/workspace/privacy?from=ada', '/workspace/privacy ada');
  await open('/settings?from=ada', '/settings ada');
  expect(screen.getByTestId('held')).toHaveTextContent(/privacy"/);
});

afterEach(() => {
  jest.restoreAllMocks();
});

async function expectNothingOfAda(): Promise<void> {
  expectAddress('/');
  expect(screen.getByTestId('held')).not.toHaveTextContent(/ada|privacy"/);
  expect(router.canGoBack()).toBe(false);
  await open('/settings', '/settings');
  expect(await pressBack()).toBe(true);
  expectAddress('/');
  expect(await pressBack()).toBe(false);
}

it('gives the next account no screen of the one that signed out', async () => {
  await setSession(SIGNED_OUT);
  expectAddress('/sign-in');
  await setSession(BOB);
  await expectNothingOfAda();
});

it('gives the next account no screen of the one before when nobody signed out in between', async () => {
  await setSession(BOB);
  await expectNothingOfAda();
});

it('keeps the open screen when the token of the same account changes', async () => {
  await setSession({ ...ADA, accessToken: 'renewed-token-of-ada' });
  expectAddress('/settings ada');
  expect(await pressBack()).toBe(true);
  expectAddress('/workspace/privacy ada');
});
