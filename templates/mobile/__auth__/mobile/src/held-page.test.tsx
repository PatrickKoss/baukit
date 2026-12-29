{% if context.pwa and not context.web %}import { useEffect, useState, type ReactElement } from 'react';
import { Platform, Pressable, Text } from 'react-native';
import { act, fireEvent, screen } from '@testing-library/react-native';
import { fakeAccessToken } from '@baukit/api-runtime/testing';
import type { BrowserLoginOptions } from '@baukit/auth-web';
import { dropHeldParams, useHeldParams } from '@baukit/navigation';
import { Navigator, router, Slot, useLocalSearchParams } from 'expo-router';
import { Tabs } from 'expo-router/js-tabs';
import { renderRouter } from 'expo-router/testing-library';

import type { ProductAuth } from './auth';

type Session = Pick<ProductAuth, 'ready' | 'sessionExpiredReason' | 'signInStopped'> & {
  readonly account?: string;
};

const mockSignIn = jest.fn<Promise<unknown>, []>();
jest.mock('./auth', () => ({
  useAuth: () => ({ ready: true, providerLabel: 'the provider', signIn: mockSignIn }),
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ mode: 'light', theme: theme.createTheme('light') }) };
});
jest.mock('./routes', () => {
  const { createHeldRouteGuard, createRouteGuard } =
    jest.requireActual<typeof import('@baukit/navigation')>('@baukit/navigation');
  const routes = [
    '/',
    '/profile',
    '/join',
    '/invite',
    '/invite/[token]',
    '/reset',
    '/reset/[token]',
  ] as const;
  const storage = {
    '/invite/[token]': { memory: true, opensAt: '/invite' },
    '/reset/[token]': { memory: true, opensAt: '/reset' },
  } as const;
  return {
    parseAppRoute: createRouteGuard(routes),
    parseStoredRoute: createRouteGuard(routes, { storage }),
    parseSignInReturn: createRouteGuard(routes, { storage }),
    parseHeldPage: createHeldRouteGuard(routes, {
      storage,
      keepQuery: { '/join': ['tab'] },
      secretQuery: { '/join': ['code'] },
    }),
  };
});

import SignInScreen from '../app/(auth)/sign-in';
import { heldPage } from './held-page';
import { initializeI18n } from './localization/i18n';
import { rememberStartLink } from './opened-link';
import { useLinkForOneAccount, useSignInReturn } from './sign-in-return';
import { browserSignInClient } from './sign-in/browser-client';
import { useWebSignInReturn } from './web-sign-in-return';

const CODE = 'one-time-code';
const SIGNED_OUT: Session = { ready: true };
const ADA: Session = { ready: true, account: 'ada' };
const BOB: Session = { ready: true, account: 'bob' };

const redeem = jest.fn<undefined, [string]>();
const written: string[] = [];
const stored = new Map<string, string>();
const originals = (['location', 'sessionStorage', 'localStorage'] as const).map(
  (name) => [name, Object.getOwnPropertyDescriptor(window, name)] as const,
);

/** The backend and the client of the browser keep one page between two page loads. */
let keptRoute: string | undefined;
const login = jest.fn((options?: BrowserLoginOptions) => {
  if (options?.returnRoute !== undefined) keptRoute = options.returnRoute ?? undefined;
  return Promise.resolve();
});

function signInClient(isBack: boolean) {
  return browserSignInClient(() => ({
    login,
    handleCallback: () => Promise.resolve(isBack),
    takeReturnRoute: () => {
      const route = keptRoute;
      keptRoute = undefined;
      return route;
    },
    accessToken: () =>
      Promise.resolve(isBack ? fakeAccessToken({ sub: 'ada', exp: 4_000_000_000 }) : undefined),
    subscribeSessionExpired: () => () => undefined,
    logout: () => Promise.resolve(true),
    clearSession: () => undefined,
  }));
}

function CodePage({ pattern, name }: { readonly pattern: string; readonly name: string }) {
  const own = useLocalSearchParams<{ token?: string; code?: string }>();
  const held = useHeldParams(pattern);
  const code = own.token ?? own.code ?? held?.['token'] ?? held?.['code'];
  if (code === undefined) return <Text>Open the link again</Text>;
  return (
    <>
      <Text>{`${name} ${code}`}</Text>
      <Pressable
        accessibilityRole="button"
        onPress={() => {
          redeem(code);
        }}
      >
        <Text>Accept</Text>
      </Pressable>
    </>
  );
}

const invite = () => <CodePage pattern="/invite/[token]" name="Invitation" />;
const reset = () => <CodePage pattern="/reset/[token]" name="Reset" />;

async function loadPage(address: string, first: Session = { ready: false }) {
  heldPage.drop();
  dropHeldParams();
  const { search } = new URL(address, 'https://app.example');
  Object.defineProperty(window, 'location', { configurable: true, value: { search } });
  let update: (next: Session) => void = () => undefined;
  function Layout(): ReactElement {
    const [session, setSession] = useState(first);
    useEffect(() => {
      update = setSession;
    }, []);
    const signedIn = session.account !== undefined;
    useLinkForOneAccount(session.account);
    useWebSignInReturn(signedIn, session);
    useSignInReturn(signedIn, session.ready);
    return (
      <Navigator>
        <Tabs.Protected guard={!signedIn}>
          <Tabs.Screen name="(auth)/sign-in" />
        </Tabs.Protected>
        <Tabs.Protected guard={signedIn}>
          <Tabs.Screen name="index" />
          <Tabs.Screen name="profile" />
          <Tabs.Screen name="join" />
          <Tabs.Screen name="invite/index" />
          <Tabs.Screen name="invite/[token]" />
        </Tabs.Protected>
        <Tabs.Screen name="reset/index" />
        <Tabs.Screen name="reset/[token]" />
        <Slot />
      </Navigator>
    );
  }
  const rendering = renderRouter(
    {
      _layout: Layout,
      index: () => <Text>Start screen</Text>,
      '(auth)/sign-in': SignInScreen,
      profile: () => <Text>Profile screen</Text>,
      join: () => <CodePage pattern="/join" name="Membership" />,
      'invite/index': invite,
      'invite/[token]': invite,
      'reset/index': reset,
      'reset/[token]': reset,
    },
    { initialUrl: address },
  );
  const { unmount } = await rendering;
  return {
    session: (next: Session) =>
      act(() => {
        update(next);
      }),
    address: () => rendering.getPathnameWithParams(),
    unmount,
  };
}

type Page = Awaited<ReturnType<typeof loadPage>>;

async function leaveForProvider(page: Page): Promise<void> {
  const client = signInClient(false);
  mockSignIn.mockImplementation(() => client.signIn({ entry: 'login' }));
  await fireEvent.press(await screen.findByRole('button', { name: 'Sign in with the provider' }));
  await page.unmount();
}

async function returnFromProvider(): Promise<Page> {
  const page = await loadPage('/');
  await signInClient(true).initialize();
  await page.session(ADA);
  return page;
}

async function openAndLeave(address: string): Promise<void> {
  const page = await loadPage(address);
  await page.session(SIGNED_OUT);
  await leaveForProvider(page);
}

function storage(name: string) {
  return {
    getItem: (key: string) => stored.get(`${name} ${key}`) ?? null,
    setItem: (key: string, value: string) => {
      written.push(value);
      stored.set(`${name} ${key}`, value);
    },
    removeItem: (key: string) => stored.delete(`${name} ${key}`),
  };
}

beforeEach(async () => {
  await initializeI18n('en');
  keptRoute = undefined;
  stored.clear();
  written.length = 0;
  login.mockClear();
  redeem.mockClear();
  jest.replaceProperty(Platform, 'OS', 'web');
  for (const name of ['sessionStorage', 'localStorage']) {
    Object.defineProperty(window, name, { configurable: true, value: storage(name) });
  }
});

afterEach(() => {
  jest.restoreAllMocks();
  for (const [name, original] of originals) {
    if (original === undefined) Reflect.deleteProperty(window, name);
    else Object.defineProperty(window, name, original);
  }
});

it.each([
  ['a path', `/invite/${CODE}?utm=a#top`, `/invite/${CODE}`, `Invitation ${CODE}`, '/invite'],
  [
    'a query',
    `/join?code=${CODE}&tab=a&utm=b`,
    `/join?tab=a&code=${CODE}`,
    `Membership ${CODE}`,
    '/join?tab=a',
  ],
  ['a page without a session', `/reset/${CODE}`, `/reset/${CODE}`, `Reset ${CODE}`, '/reset'],
])('opens %s with a code again after the sign-in', async (_kind, link, route, text, address) => {
  const page = await loadPage(link);
  await page.session(SIGNED_OUT);
  if (link.startsWith('/reset')) {
    await act(() => {
      router.navigate('/sign-in');
    });
  }
  expect(page.address()).toBe('/sign-in');
  await leaveForProvider(page);
  expect(login).toHaveBeenCalledWith({ entry: 'login', returnRoute: route });

  const back = await returnFromProvider();
  expect(await screen.findByText(text)).toBeOnTheScreen();
  expect(back.address()).toBe(address);
  expect(written.join('\n')).not.toContain(CODE);
});

it('redeems the code only after a press', async () => {
  await openAndLeave(`/invite/${CODE}`);
  await returnFromProvider();
  const accept = await screen.findByRole('button', { name: 'Accept' });
  expect(redeem).not.toHaveBeenCalled();
  await fireEvent.press(accept);
  expect(redeem.mock.calls).toEqual([[CODE]]);
});

it.each([
  'https://evil.example/invite/a',
  '//evil.example',
  '/profile',
  '/unknown/a',
  `/invite/${CODE}/more`,
])('does not open %s from the answer of the backend', async (route) => {
  await openAndLeave(`/invite/${CODE}`);
  keptRoute = route;
  await returnFromProvider();
  expect(await screen.findByText('Start screen')).toBeOnTheScreen();
});

it('opens the start screen when the backend kept nothing', async () => {
  await openAndLeave(`/invite/${CODE}`);
  keptRoute = undefined;
  await returnFromProvider();
  expect(await screen.findByText('Start screen')).toBeOnTheScreen();
});

it('keeps the page when the person tries again after a stopped sign-in', async () => {
  await openAndLeave(`/invite/${CODE}`);
  const stopped = await loadPage('/');
  await stopped.session({ ...SIGNED_OUT, signInStopped: true });
  await leaveForProvider(stopped);
  expect(login).toHaveBeenLastCalledWith({ entry: 'login' });
  await returnFromProvider();
  expect(await screen.findByText(`Invitation ${CODE}`)).toBeOnTheScreen();
});

it('forgets the page for a sign-in from another page', async () => {
  await openAndLeave(`/invite/${CODE}`);
  await openAndLeave('/profile');
  expect(login).toHaveBeenLastCalledWith({ entry: 'login', returnRoute: null });
  await returnFromProvider();
  expect(await screen.findByText('Profile screen')).toBeOnTheScreen();
});

it.each([
  ['the sign-out', SIGNED_OUT],
  ['another account', BOB],
])('forgets the code after %s', async (_name, next) => {
  await openAndLeave(`/invite/${CODE}`);
  const back = await returnFromProvider();
  expect(await screen.findByText(`Invitation ${CODE}`)).toBeOnTheScreen();
  await back.session(next);
  await back.session(BOB);
  expect(screen.queryByText(`Invitation ${CODE}`)).not.toBeOnTheScreen();
});

it('leaves a page that a session opened at its address', async () => {
  const page = await loadPage(`/invite/${CODE}`);
  await page.session(ADA);
  expect(await screen.findByText(`Invitation ${CODE}`)).toBeOnTheScreen();
  expect(page.address()).toBe(`/invite/${CODE}`);
});

it('does not ask for a page on which the session ended', async () => {
  const page = await loadPage(`/invite/${CODE}`, ADA);
  await page.session({ ...SIGNED_OUT, sessionExpiredReason: 'refresh_rejected' });
  await leaveForProvider(page);
  expect(JSON.stringify(login.mock.calls)).not.toContain(CODE);
  expect(written.join('\n')).not.toContain(CODE);
});

it('serves the native app with the same screen', async () => {
  jest.replaceProperty(Platform, 'OS', 'ios');
  const link = `/invite/${CODE}`;
  rememberStartLink(link, link, (path) => path);
  const page = await loadPage(link);
  await page.session(SIGNED_OUT);
  await page.session(ADA);
  expect(await screen.findByText(`Invitation ${CODE}`)).toBeOnTheScreen();
  expect(page.address()).toBe('/invite');
});
{% endif %}