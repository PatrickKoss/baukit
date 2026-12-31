{% if context.pwa and not context.web %}import { useEffect, type PropsWithChildren, type ReactElement } from 'react';
import { Platform, Text } from 'react-native';
import { act, screen } from '@testing-library/react-native';
import { Slot } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import type { ProductAuth } from './auth';

type Session = Pick<
  ProductAuth,
  'accessToken' | 'finishingSignIn' | 'ready' | 'sessionUnavailable' | 'subject'
>;

let mockSession: Session = { ready: false };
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
jest.mock('./app-shell', () => ({ AppShell: ({ children }: PropsWithChildren) => children }));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});
jest.mock('@baukit/navigation/expo-router', () => ({
  ...jest.requireActual<typeof import('@baukit/navigation/expo-router')>(
    '@baukit/navigation/expo-router',
  ),
  useWebHistorySnapshot: jest.fn(),
}));
/** `Stack` measures DOM elements in the web build, which this renderer does not have. */
jest.mock('expo-router', () => {
  const router = jest.requireActual<typeof import('expo-router')>('expo-router');
  const { Protected, Screen } =
    jest.requireActual<typeof import('expo-router/js-tabs')>('expo-router/js-tabs').Tabs;
  const Stack = ({ children }: PropsWithChildren) => (
    <router.Navigator>
      {children}
      <router.Slot />
    </router.Navigator>
  );
  return { ...router, Stack: Object.assign(Stack, { Protected, Screen }) };
});

import RootLayout from '../app/_layout';
import AuthLayout from '../app/(auth)/_layout';
import { initializeI18n } from './localization/i18n';

const SIGNED_IN: Session = { ready: true, accessToken: 'token', subject: 'subject' };
const originalLocation = Object.getOwnPropertyDescriptor(window, 'location');
const mounted = jest.fn();

function page(name: string) {
  return function Page(): ReactElement {
    useEffect(() => {
      mounted(name);
    }, []);
    return <Text>{name}</Text>;
  };
}

function openPage(initialUrl: string) {
  return renderRouter(
    {
      _layout: RootLayout,
      '(auth)/_layout': AuthLayout,
      '(auth)/sign-in': page('Sign-in screen'),
      '(tabs)/_layout': () => <Slot />,
      '(tabs)/index': page('Start screen'),
      '(tabs)/workspace/privacy': page('Privacy screen'),
{% if context.backend %}      'settings/activity': () => null,
      'settings/permissions': () => null,
{% endif %}      'delete-profile': () => null,
    },
    { initialUrl },
  );
}

function publish(session: Session) {
  return act(() => {
    mockSession = session;
    for (const listener of mockListeners) listener();
  });
}

beforeEach(async () => {
  await initializeI18n('en');
  jest.replaceProperty(Platform, 'OS', 'web');
  Object.defineProperty(window, 'location', { configurable: true, value: { search: '' } });
  mounted.mockClear();
  mockSession = { ready: false };
});

afterEach(() => {
  jest.restoreAllMocks();
  if (originalLocation === undefined) Reflect.deleteProperty(window, 'location');
  else Object.defineProperty(window, 'location', originalLocation);
});

it('mounts only the page of the address when the session comes back', async () => {
  await openPage('/workspace/privacy');
  expect(screen.getByText('Preparing sign in...')).toBeOnTheScreen();
  await publish(SIGNED_IN);
  expect(await screen.findByText('Privacy screen')).toBeOnTheScreen();
  expect(mounted.mock.calls).toEqual([['Privacy screen']]);
});

it.each<[string, Session]>([
  ['nobody is signed in', { ready: true }],
  ['a sign-in finishes', { ready: false, finishingSignIn: true }],
  ['the provider does not answer', { ready: false, sessionUnavailable: true }],
])('shows the sign-in screen when %s', async (_case, session) => {
  await openPage('/workspace/privacy');
  await publish(session);
  expect(await screen.findByText('Sign-in screen')).toBeOnTheScreen();
  expect(mounted).not.toHaveBeenCalledWith('Privacy screen');
});

it('shows the sign-in screen while another tab changes the account', async () => {
  await openPage('/');
  await publish(SIGNED_IN);
  await publish({ ready: false });
  expect(await screen.findByText('Sign-in screen')).toBeOnTheScreen();
});
{% endif %}