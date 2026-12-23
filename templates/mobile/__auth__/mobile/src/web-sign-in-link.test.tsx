{% if context.pwa and not context.web %}import { useState, type ReactElement } from 'react';
import { Platform, Text } from 'react-native';
import { act, fireEvent, screen } from '@testing-library/react-native';
import { Navigator, router, Slot } from 'expo-router';
import { Tabs } from 'expo-router/js-tabs';
import { renderRouter } from 'expo-router/testing-library';

import type { ProductAuth } from './auth';

type Session = Pick<ProductAuth, 'ready' | 'sessionExpiredReason' | 'signInStopped'> & {
  readonly signedIn: boolean;
};

jest.mock('./auth', () => ({
  useAuth: () => ({
    ready: true,
    providerLabel: 'the provider',
    signIn: () => Promise.resolve({ status: 'redirecting' }),
  }),
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ mode: 'light', theme: theme.createTheme('light') }) };
});

import SignInScreen from '../app/(auth)/sign-in';
import { initializeI18n } from './localization/i18n';
import { useSignInReturn } from './sign-in-return';
import { useWebSignInReturn } from './web-sign-in-return';

const RESTORING: Session = { signedIn: false, ready: false };
const SIGNED_OUT: Session = { signedIn: false, ready: true };
const SIGNED_IN: Session = { signedIn: true, ready: true };
const EXPIRED: Session = { ...SIGNED_OUT, sessionExpiredReason: 'refresh_rejected' };

const stored = new Map<string, string>();
const originalStorage = Object.getOwnPropertyDescriptor(window, 'sessionStorage');

async function loadPage(initialUrl: string, first: Session = RESTORING) {
  let update: (next: Session) => void = () => undefined;
  function Layout(): ReactElement {
    const [session, setSession] = useState(first);
    update = setSession;
    useWebSignInReturn(session.signedIn, session);
    useSignInReturn(session.signedIn, session.ready);
    return (
      <Navigator>
        <Tabs.Protected guard={!session.signedIn}>
          <Tabs.Screen name="(auth)/sign-in" />
        </Tabs.Protected>
        <Tabs.Protected guard={session.signedIn}>
          <Tabs.Screen name="index" />
          <Tabs.Screen name="settings" />
          <Tabs.Screen name="profile" />
        </Tabs.Protected>
        <Tabs.Screen name="delete-profile" />
        <Slot />
      </Navigator>
    );
  }
  const page = await renderRouter(
    {
      _layout: Layout,
      index: () => <Text>Start screen</Text>,
      '(auth)/sign-in': SignInScreen,
      settings: () => <Text>Settings screen</Text>,
      profile: () => <Text>Profile screen</Text>,
      'delete-profile': () => <Text>Open to everybody</Text>,
    },
    { initialUrl },
  );
  return {
    session: (next: Session) =>
      act(() => {
        update(next);
      }),
    close: () => page.unmount(),
  };
}

type Page = Awaited<ReturnType<typeof loadPage>>;

async function leaveForProvider(page: Page): Promise<void> {
  await fireEvent.press(await screen.findByRole('button', { name: 'Sign in with the provider' }));
  await page.close();
}

async function returnFromProvider(): Promise<Page> {
  const page = await loadPage('/');
  await page.session(SIGNED_IN);
  return page;
}

beforeEach(async () => {
  await initializeI18n('en');
  stored.clear();
  jest.replaceProperty(Platform, 'OS', 'web');
  Object.defineProperty(window, 'sessionStorage', {
    configurable: true,
    value: {
      getItem: (key: string) => stored.get(key) ?? null,
      setItem: (key: string, value: string) => stored.set(key, value),
      removeItem: (key: string) => stored.delete(key),
    },
  });
});

afterEach(() => {
  jest.restoreAllMocks();
  if (originalStorage === undefined) Reflect.deleteProperty(window, 'sessionStorage');
  else Object.defineProperty(window, 'sessionStorage', originalStorage);
});

it('opens a link after the sign-in and stores nothing of its query', async () => {
  const page = await loadPage('/settings?code=one-time&state=secret');
  await page.session(SIGNED_OUT);
  await leaveForProvider(page);
  expect([...stored.values()]).toEqual(['/settings']);
  await returnFromProvider();
  expect(await screen.findByText('Settings screen')).toBeOnTheScreen();
  expect(stored.size).toBe(0);
});

it('stores a requested route without its query', async () => {
  await leaveForProvider(await loadPage('/sign-in?returnTo=%2Fsettings%3Fcode%3Done', SIGNED_OUT));
  expect([...stored.values()]).toEqual(['/settings']);
});

it('returns to the page on which the session expired', async () => {
  const page = await loadPage('/', SIGNED_IN);
  await act(() => {
    router.push('/profile');
  });
  await page.session(EXPIRED);
  await leaveForProvider(page);
  await returnFromProvider();
  expect(await screen.findByText('Profile screen')).toBeOnTheScreen();
});

it.each([
  ['a sign-out', SIGNED_IN, SIGNED_OUT],
  ['a sign-out after an earlier expiry', { ...EXPIRED, signedIn: true }, EXPIRED],
  ['an erasure', SIGNED_IN, { ...SIGNED_OUT, sessionExpiredReason: 'profile_erased' }],
] as const)(
  'opens the start screen for the next account after %s',
  async (_name, before, after) => {
    const page = await loadPage('/settings', before);
    await page.session(after);
    await leaveForProvider(page);
    await returnFromProvider();
    expect(await screen.findByText('Start screen')).toBeOnTheScreen();
  },
);

it('keeps the link when the provider refuses the sign-in', async () => {
  const page = await loadPage('/settings');
  await page.session(SIGNED_OUT);
  await leaveForProvider(page);
  const refused = await loadPage('/');
  await refused.session({ ...SIGNED_OUT, signInStopped: true });
  await leaveForProvider(refused);
  await returnFromProvider();
  expect(await screen.findByText('Settings screen')).toBeOnTheScreen();
});

it('prefers a later returnTo to the opened link', async () => {
  const page = await loadPage('/settings');
  await page.session(SIGNED_OUT);
  await act(() => {
    router.replace('/sign-in?returnTo=%2Fprofile');
  });
  await leaveForProvider(page);
  await returnFromProvider();
  expect(await screen.findByText('Profile screen')).toBeOnTheScreen();
});

it('drops the link when the user opens a screen that needs no session', async () => {
  const page = await loadPage('/settings');
  await page.session(SIGNED_OUT);
  await act(() => {
    router.replace('/delete-profile');
  });
  await act(() => {
    router.replace('/sign-in');
  });
  await leaveForProvider(page);
  await returnFromProvider();
  expect(await screen.findByText('Start screen')).toBeOnTheScreen();
});
{% endif %}