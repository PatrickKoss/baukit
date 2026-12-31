import {
  useCallback,
  useEffect,
  useSyncExternalStore,
  type PropsWithChildren,
  type ReactElement,
} from 'react';
import { Linking, Platform, Text } from 'react-native';
import { act, fireEvent, screen } from '@testing-library/react-native';
import { router, Slot, useFocusEffect, useLocalSearchParams, type Href } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import type { ProductAuth } from './auth';

type Session = Pick<ProductAuth, 'accessToken' | 'ready' | 'sessionExpiredReason' | 'subject'>;

let mockOpenedLink: object = {};
let mockKeptRoute: object = {};
let mockLink: string | null = null;
let mockSession: Session = { ready: false };
/** The secure store and the two storages of a browser. */
const mockStored = new Map<string, string>();
const mockWritten: string[] = [];
const mockSignIn = jest.fn(() => Promise.resolve({ status: 'redirecting' }));
const mockSessionListeners = new Set<() => void>();
const mockLinkListeners = new Set<(event: { url: string }) => void>();

function mockWrite(key: string, value: string): void {
  mockWritten.push(`${key} ${value}`);
  mockStored.set(key, value);
}

const mockAuth = {
  useSession: (): Session =>
    useSyncExternalStore(
      (listener) => {
        mockSessionListeners.add(listener);
        return () => mockSessionListeners.delete(listener);
      },
      () => mockSession,
    ),
};

jest.mock('expo-secure-store', () => ({
  WHEN_UNLOCKED_THIS_DEVICE_ONLY: 6,
  getItemAsync: (key: string) => Promise.resolve(mockStored.get(key) ?? null),
  setItemAsync: (key: string, value: string) => {
    mockWrite(key, value);
    return Promise.resolve();
  },
  deleteItemAsync: (key: string) => Promise.resolve(mockStored.delete(key)),
}));
jest.mock('expo-linking', () => ({
  ...jest.requireActual<typeof import('expo-linking')>('expo-linking'),
  createURL: (path: string) =>
    `${jest.requireActual<typeof import('./product')>('./product').PRODUCT_NAME}://${path}`,
  getLinkingURL: () => mockLink,
  addEventListener: (_type: 'url', listener: (event: { url: string }) => void) => {
    mockLinkListeners.add(listener);
    return { remove: () => mockLinkListeners.delete(listener) };
  },
}));
jest.mock(
  './opened-link',
  () => new Proxy({}, { get: (_target, name): unknown => Reflect.get(mockOpenedLink, name) }),
);
jest.mock(
  './kept-route',
  () => new Proxy({}, { get: (_target, name): unknown => Reflect.get(mockKeptRoute, name) }),
);
jest.mock('expo-router/build/react-navigation/elements/useFrameSize', () => ({
  useFrameSize: (select: (frame: object) => unknown) => select({ width: 390, height: 844 }),
  FrameSizeProvider: ({ render }: { readonly render: (frame: object) => ReactElement }) =>
    render({}),
}));
jest.mock('@baukit/navigation/expo-router', () => ({
  ...jest.requireActual<typeof import('@baukit/navigation/expo-router')>(
    '@baukit/navigation/expo-router',
  ),
  useWebHistorySnapshot: jest.fn(),
}));
jest.mock('./routes', () => {
  const { createHeldRouteGuard, createRouteGuard } =
    jest.requireActual<typeof import('@baukit/navigation')>('@baukit/navigation');
  const routes = [
    '/',
    '/profile',
    '/items/[id]',
    '/invite/[token]',
    '/public-invite/[token]',
  ] as const;
  const storage = {
    '/items/[id]': 'stored',
    '/invite/[token]': 'memory',
    '/public-invite/[token]': 'memory',
  } as const;
  return {
    parseAppRoute: createRouteGuard(routes),
    parseStoredRoute: createRouteGuard(routes, { storage }),
    parseHeldPage: createHeldRouteGuard(routes, { storage }),
    parseSignInReturn: createRouteGuard(routes, {
      keepQuery: { '/items/[id]': ['tab'], '/invite/[token]': ['tab'] },
      storage,
    }),
  };
});
jest.mock('./auth', () => ({
  AuthProvider: ({ children }: PropsWithChildren) => children,
  useAuth: () => ({
    ...mockAuth.useSession(),
    providerLabel: 'the provider',
    signIn: mockSignIn,
  }),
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
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ mode: 'light', theme: theme.createTheme('light') }) };
});

import RootLayout from '../app/_layout';
import AuthLayout from '../app/(auth)/_layout';
import SignInScreen from '../app/(auth)/sign-in';
import * as nativeIntent from '../app/+native-intent';
import { initializeI18n } from './localization/i18n';
import { PRODUCT_NAME } from './product';

const ADA: Session = { ready: true, accessToken: 'token-of-ada', subject: 'ada' };
const BOB: Session = { ready: true, accessToken: 'token-of-bob', subject: 'bob' };
const SIGNED_OUT: Session = { ready: true };
const CODE = 'one-time-code';
const PLATFORMS = ['android', 'ios'{% if context.pwa and not context.web %}, 'web'{% endif %}] as const;
const STEP_MS = 10;
const SETTLE_MS = 200;
const ANSWER_MS = 50;

/** The invitation that the API of the product keeps for each account. */
const waitingInvitations = new Map<string | undefined, string>();
const originals = (['location', 'sessionStorage', 'localStorage'] as const).map(
  (name) => [name, Object.getOwnPropertyDescriptor(window, name)] as const,
);

function askForInvitation(token: string | undefined): Promise<string | undefined> {
  return new Promise((resolve) => {
    setTimeout(() => {
      resolve(waitingInvitations.get(token));
    }, ANSWER_MS);
  });
}

function StartScreen(): ReactElement {
  const { accessToken } = mockAuth.useSession();
  useFocusEffect(
    useCallback(() => {
      let isOpen = true;
      void askForInvitation(accessToken).then((invitation) => {
        if (isOpen && invitation !== undefined) router.replace(invitation as Href);
      });
      return () => {
        isOpen = false;
      };
    }, [accessToken]),
  );
  return <Text>Start screen</Text>;
}

function Invitation(): ReactElement {
  const { token } = useLocalSearchParams();
  const { accessToken } = mockAuth.useSession();
  useEffect(() => {
    waitingInvitations.delete(accessToken);
  }, [accessToken]);
  return <Text>{`Invitation ${String(token)}`}</Text>;
}

function showing(text: string) {
  return (): ReactElement => <Text>{text}</Text>;
}

const app = {
  _layout: RootLayout,
  '+native-intent': nativeIntent,
  '(auth)/_layout': AuthLayout,
  '(auth)/sign-in': SignInScreen,
  '(tabs)/_layout': Slot,
  '(tabs)/index': StartScreen,
  '(tabs)/profile': showing('Profile screen'),
  '(tabs)/items/[id]': showing('Item screen'),
  '(tabs)/invite/[token]': Invitation,
{% if context.backend %}  'settings/activity': () => null,
  'settings/permissions': () => null,
{% endif %}  'public-invite/[token]': Invitation,
};

async function step(update: () => void): Promise<void> {
  await act(() => {
    update();
  });
  for (let passed = 0; passed < SETTLE_MS; passed += STEP_MS) {
    await act(async () => {
      await jest.advanceTimersByTimeAsync(STEP_MS);
    });
  }
}

function publish(session: Session): Promise<void> {
  return step(() => {
    mockSession = session;
    for (const listener of mockSessionListeners) listener();
  });
}

function startProcess(): void {
  const native = jest.requireActual<typeof import('react-native')>('react-native');
  jest.isolateModules(() => {
    jest.doMock('react-native', () => native);
    mockKeptRoute = jest.requireActual<typeof import('./kept-route')>('./kept-route');
    mockOpenedLink = jest.requireActual<typeof import('./opened-link')>('./opened-link');
  });
}

/** Starts the app with only the storages left of an earlier process or page. */
async function openApp(path: string | null) {
  startProcess();
  const link = path === null ? null : `${PRODUCT_NAME}:/${path}`;
  mockSession = { ready: false };
  mockLink = link;
  jest.spyOn(Linking, 'getInitialURL').mockImplementation(() => Promise.resolve(link));
  const { search } = new URL(path ?? '/', 'https://app.example');
  Object.defineProperty(window, 'location', { configurable: true, value: { search } });
  const initialUrl = Platform.OS === 'web' ? (path ?? '/') : null;
  const rendering = renderRouter(app, { initialUrl });
  const { unmount } = await rendering;
  await step(() => undefined);
  await publish(SIGNED_OUT);
  return { unmount, getPathnameWithParams: () => rendering.getPathnameWithParams() };
}

function go(route: string): Promise<void> {
  return step(() => {
    router.navigate(route as Href);
  });
}

async function startSignIn(): Promise<void> {
  await fireEvent.press(await screen.findByRole('button', { name: 'Sign in with the provider' }));
  await step(() => undefined);
}

function expectCodeNowhere(): void {
  const kept = [...mockStored].flat().concat(mockWritten).join('\n').toLowerCase();
  expect(kept).not.toContain(CODE);
  expect(kept).not.toContain('invite');
  expect(JSON.stringify(mockSignIn.mock.calls)).not.toContain(CODE);
}

function browserStorage(name: string) {
  return {
    getItem: (key: string) => mockStored.get(`${name} ${key}`) ?? null,
    setItem: (key: string, value: string) => {
      mockWrite(`${name} ${key}`, value);
    },
    removeItem: (key: string) => mockStored.delete(`${name} ${key}`),
  };
}

beforeEach(async () => {
  await initializeI18n('en');
  jest.useFakeTimers();
  mockStored.clear();
  mockWritten.length = 0;
  mockSignIn.mockClear();
  waitingInvitations.clear();
  for (const name of ['sessionStorage', 'localStorage']) {
    Object.defineProperty(window, name, { configurable: true, value: browserStorage(name) });
  }
});

afterEach(() => {
  for (const [name, original] of originals) {
    if (original === undefined) Reflect.deleteProperty(window, name);
    else Object.defineProperty(window, name, original);
  }
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe.each(PLATFORMS)('a route that stays in memory on %s', (os) => {
  beforeEach(() => {
    jest.replaceProperty(Platform, 'OS', os);
  });

  it.each([
    ['path', `/invite/${CODE}`],
    ['encoded path', `/invite/${CODE.replace('-', '%2D')}`],
    ['query', `/invite/a?tab=${CODE}`],
    ['fragment', `/invite/a#${CODE}`],
  ])('is not on the device with a code in the %s', async (_form, link) => {
    const first = await openApp(link);
    await startSignIn();
    expect(first.getPathnameWithParams()).toMatch(/^\/(sign-in)?$/u);
    expectCodeNowhere();
    await first.unmount();

    await openApp(null);
    await publish(ADA);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
    expectCodeNowhere();
  });

  it('is not on the device after a sign-in from a page that needs no session', async () => {
    const first = await openApp(`/public-invite/${CODE}?tab=${CODE}#${CODE}`);
    expect(screen.getByText(`Invitation ${CODE}`)).toBeOnTheScreen();
    await go('/sign-in');
    await startSignIn();
    expectCodeNowhere();
    await first.unmount();

    await openApp(null);
    await publish(ADA);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('is not on the device when the app asks for it with returnTo', async () => {
    const first = await openApp(null);
    await go(`/sign-in?returnTo=${encodeURIComponent(`/invite/${CODE}?tab=${CODE}#${CODE}`)}`);
    await startSignIn();
    expectCodeNowhere();
    await first.unmount();

    await openApp(null);
    await publish(ADA);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('replaces a stored route that waited before', async () => {
    const first = await openApp('/items/42');
    await startSignIn();
    expect([...mockStored.values()].join()).toContain('/items/42');
    await first.unmount();
    const second = await openApp(`/invite/${CODE}`);
    await startSignIn();
    expect(mockStored.size).toBe(0);
    await second.unmount();

    await openApp(null);
    await publish(ADA);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('leaves a stored route with a parameter as it was', async () => {
    const first = await openApp(`/items/42?code=${CODE}#${CODE}`);
    await startSignIn();
    expectCodeNowhere();
    await first.unmount();

    await openApp(null);
    await publish(ADA);
    expect(screen.getByText('Item screen')).toBeOnTheScreen();
  });
});

describe.each(['android', 'ios'] as const)('the running app on %s', (os) => {
  it.each([
    ['a link', `/invite/${CODE}`],
    ['returnTo', `/sign-in?returnTo=%2Finvite%2F${CODE}`],
  ])('opens a route that stays in memory after the sign-in from %s', async (_name, route) => {
    jest.replaceProperty(Platform, 'OS', os);
    await openApp(route.startsWith('/sign-in') ? null : route);
    if (route.startsWith('/sign-in')) await go(route);
    await startSignIn();
    await publish(ADA);
    expect(screen.getByText(`Invitation ${CODE}`)).toBeOnTheScreen();
    expectCodeNowhere();
  });
});

describe.each(PLATFORMS)('a page that the app opens after the sign-in on %s', (os) => {
  beforeEach(() => {
    jest.replaceProperty(Platform, 'OS', os);
    waitingInvitations.set(ADA.accessToken, `/public-invite/${CODE}`);
  });

  it('opens once, for the account that has signed in', async () => {
    await openApp(null);
    await startSignIn();
    await publish(ADA);
    expect(screen.getByText(`Invitation ${CODE}`)).toBeOnTheScreen();
    await go('/');
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
    await publish(SIGNED_OUT);
    await publish(BOB);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('opens neither for the account before nor for the one after', async () => {
    await openApp(null);
    await publish(BOB);
    await publish(ADA);
    expect(screen.getByText(`Invitation ${CODE}`)).toBeOnTheScreen();
    await publish(BOB);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('waits behind a link that the person opened', async () => {
    await openApp('/profile');
    await startSignIn();
    await publish(ADA);
    expect(screen.getByText('Profile screen')).toBeOnTheScreen();
    await go('/');
    expect(screen.getByText(`Invitation ${CODE}`)).toBeOnTheScreen();
  });

  it('waits behind the returnTo of the sign-in', async () => {
    await openApp(null);
    await go('/sign-in?returnTo=%2Fprofile');
    await startSignIn();
    await publish(ADA);
    expect(screen.getByText('Profile screen')).toBeOnTheScreen();
  });
});
