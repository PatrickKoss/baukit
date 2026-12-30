import { useSyncExternalStore, type PropsWithChildren, type ReactElement } from 'react';
import { Linking, Platform, Text } from 'react-native';
import { act, screen } from '@testing-library/react-native';
import { router, Slot } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import type { ProductAuth } from './auth';

type Session = Pick<ProductAuth, 'accessToken' | 'ready' | 'subject'>;

let mockOpenedLink: object = {};
let mockKeptRoute: object = {};
let mockLink: string | null = null;
let mockSession: Session = { ready: false };
let mockStorageFails = false;
const mockStored = new Map<string, string>();
const mockSessionListeners = new Set<() => void>();
const mockLinkListeners = new Set<(event: { url: string }) => void>();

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

function mockStorage<T>(access: () => T): Promise<T> {
  return mockStorageFails ? Promise.reject(new Error('locked')) : Promise.resolve(access());
}

jest.mock('expo-secure-store', () => ({
  WHEN_UNLOCKED_THIS_DEVICE_ONLY: 6,
  getItemAsync: (key: string) => mockStorage(() => mockStored.get(key) ?? null),
  setItemAsync: (key: string, value: string) => mockStorage(() => mockStored.set(key, value)),
  deleteItemAsync: (key: string) => mockStorage(() => mockStored.delete(key)),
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
jest.mock('./auth', () => ({
  AuthProvider: ({ children }: PropsWithChildren) => children,
  useAuth: () => mockAuth.useSession(),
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
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

import RootLayout from '../app/_layout';
import AuthLayout from '../app/(auth)/_layout';
import * as nativeIntent from '../app/+native-intent';
import { OIDC_REDIRECT_PATH, PRODUCT_NAME } from './product';

const ADA: Session = { ready: true, accessToken: 'token-of-ada', subject: 'ada' };
const BOB: Session = { ready: true, accessToken: 'token-of-bob', subject: 'bob' };
const SIGNED_OUT: Session = { ready: true };
const CALLBACK_LINK = `${PRODUCT_NAME}://${OIDC_REDIRECT_PATH}?code=code&state=state`;
const PRIVACY_LINK = `${PRODUCT_NAME}://workspace/privacy?ticket=one-time-ticket#part`;
const PROFILE_LINK = `${PRODUCT_NAME}://profile`;
const STEP_MS = 10;
const SETTLE_MS = 200;
const LATE_MS = 400;
const HOUR_MS = 60 * 60 * 1000;

function showing(text: string) {
  return (): ReactElement => <Text>{text}</Text>;
}

const app = {
  _layout: RootLayout,
  '+native-intent': nativeIntent,
  '(auth)/_layout': AuthLayout,
  '(auth)/sign-in': showing('Sign-in screen'),
  '(tabs)/_layout': Slot,
  '(tabs)/index': showing('Start screen'),
  '(tabs)/profile': showing('Profile screen'),
  '(tabs)/settings': showing('Settings screen'),
  '(tabs)/workspace/privacy': showing('Privacy screen'),
{% if context.backend %}  'settings/activity': () => null,
  'settings/permissions': () => null,
{% endif %}  'delete-profile': showing('Delete profile screen'),
};

async function pass(milliseconds: number): Promise<void> {
  for (let passed = 0; passed < milliseconds; passed += STEP_MS) {
    await act(async () => {
      await jest.advanceTimersByTimeAsync(STEP_MS);
    });
  }
}

async function step(update: () => void): Promise<void> {
  await act(() => {
    update();
  });
  await pass(SETTLE_MS);
}

function publish(session: Session): Promise<void> {
  return step(() => {
    mockSession = session;
    for (const listener of mockSessionListeners) listener();
  });
}

/** Starts the app with only the secure store left of an earlier process. */
async function startProcess(link: string | null, answerMs = 0) {
  const native = jest.requireActual<typeof import('react-native')>('react-native');
  jest.isolateModules(() => {
    jest.doMock('react-native', () => native);
    mockKeptRoute = jest.requireActual<typeof import('./kept-route')>('./kept-route');
    mockOpenedLink = jest.requireActual<typeof import('./opened-link')>('./opened-link');
  });
  mockSession = { ready: false };
  mockLink = answerMs === 0 ? link : null;
  jest.spyOn(Linking, 'getInitialURL').mockImplementation(
    () =>
      new Promise((resolve) => {
        setTimeout(() => {
          resolve(link);
        }, answerMs);
      }),
  );
  const view = await renderRouter(app, { initialUrl: null });
  await pass(SETTLE_MS);
  return view;
}

/** The app waits for the sign-in with `link` when the system ends it. */
async function endWhileSigningIn(link: string | null, before?: () => void): Promise<void> {
  const view = await startProcess(link);
  await publish(SIGNED_OUT);
  if (before !== undefined) await step(before);
  await view.unmount();
}

beforeEach(() => {
  jest.useFakeTimers();
  mockStored.clear();
  mockStorageFails = false;
});

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe.each(['android', 'ios'] as const)('a new process during the sign-in on %s', (os) => {
  beforeEach(() => {
    jest.replaceProperty(Platform, 'OS', os);
  });

  it.each([
    ['the callback of the sign-in', CALLBACK_LINK, 0],
    ['the callback of the sign-in, which comes late', CALLBACK_LINK, LATE_MS],
    ['no link', null, 0],
  ])('opens the link of the one before after %s', async (_name, link, answerMs) => {
    await endWhileSigningIn(PRIVACY_LINK);
    await startProcess(link, answerMs);
    await publish(SIGNED_OUT);
    await publish(ADA);
    await pass(LATE_MS);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });
});

describe('a new process during the sign-in', () => {
  beforeEach(() => {
    jest.replaceProperty(Platform, 'OS', 'android');
  });

  it('opens the link when the session is there before the late callback', async () => {
    await endWhileSigningIn(PRIVACY_LINK);
    await startProcess(CALLBACK_LINK, 2 * LATE_MS);
    await publish(ADA);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
    await pass(2 * LATE_MS);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });

  it('opens the return route of the sign-in screen', async () => {
    await endWhileSigningIn(null, () => {
      router.replace('/sign-in?returnTo=%2Fsettings');
    });
    await startProcess(CALLBACK_LINK);
    await publish(ADA);
    expect(screen.getByText('Settings screen')).toBeOnTheScreen();
  });

  it('opens a link that the running app received', async () => {
    await endWhileSigningIn(PROFILE_LINK, () => {
      for (const listener of mockLinkListeners) listener({ url: PRIVACY_LINK });
    });
    await startProcess(CALLBACK_LINK);
    await publish(ADA);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });

  it('opens the link of the new process instead of the one before', async () => {
    await endWhileSigningIn(PRIVACY_LINK);
    await startProcess(PROFILE_LINK);
    await publish(SIGNED_OUT);
    await publish(ADA);
    expect(screen.getByText('Profile screen')).toBeOnTheScreen();
    expect(mockStored.size).toBe(0);
  });

  it('opens the link once more when the system ends the app twice', async () => {
    await endWhileSigningIn(PRIVACY_LINK);
    await endWhileSigningIn(null);
    await startProcess(CALLBACK_LINK);
    await publish(ADA);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });

  it('stores the route without the query and the fragment', async () => {
    await endWhileSigningIn(PRIVACY_LINK);
    const stored = [...mockStored.values()];
    expect(stored).toHaveLength(1);
    expect(stored[0]).toContain('/workspace/privacy');
    expect(stored[0]).not.toMatch(/ticket|part/u);
  });

  it.each([
    ['signs out', SIGNED_OUT],
    ['gives way to another account', BOB],
  ])('keeps the link closed for the next account when the first one %s', async (_name, next) => {
    await endWhileSigningIn(PRIVACY_LINK);
    const view = await startProcess(CALLBACK_LINK);
    await publish(ADA);
    expect(mockStored.size).toBe(0);
    await publish(next);
    await view.unmount();

    await startProcess(CALLBACK_LINK);
    await publish(BOB);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('opens the start screen when the user left the sign-in screen before', async () => {
    const view = await startProcess(null);
    await publish(SIGNED_OUT);
    await step(() => {
      router.replace('/sign-in?returnTo=%2Fsettings');
    });
    expect(mockStored.size).toBe(1);
    await step(() => {
      router.replace('/delete-profile');
    });
    expect(mockStored.size).toBe(0);
    await view.unmount();

    await startProcess(CALLBACK_LINK);
    await publish(ADA);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('opens the start screen after an hour, also when the app started in between', async () => {
    await endWhileSigningIn(PRIVACY_LINK);
    jest.setSystemTime(Date.now() + HOUR_MS / 3);
    await endWhileSigningIn(null);
    expect(mockStored.size).toBe(1);
    jest.setSystemTime(Date.now() + HOUR_MS / 3);

    await startProcess(CALLBACK_LINK);
    await publish(SIGNED_OUT);
    await publish(ADA);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
    expect(mockStored.size).toBe(0);
  });

  it('opens the start screen when the clock was set back or the entry is damaged', async () => {
    await endWhileSigningIn(PRIVACY_LINK);
    const [key = ''] = mockStored.keys();
    const damaged = [
      '{',
      '{"route":"/workspace/privacy"}',
      JSON.stringify({ route: '/missing', keptAt: Date.now() }),
      JSON.stringify({ route: '/workspace/privacy', keptAt: Date.now() + HOUR_MS }),
    ];
    for (const entry of damaged) {
      mockStored.set(key, entry);
      const view = await startProcess(CALLBACK_LINK);
      await publish(ADA);
      expect(screen.getByText('Start screen')).toBeOnTheScreen();
      expect(mockStored.size).toBe(0);
      await view.unmount();
    }
  });

  it('opens the start screen when the storage fails, and still opens a link', async () => {
    mockStorageFails = true;
    await endWhileSigningIn(PRIVACY_LINK);
    const view = await startProcess(CALLBACK_LINK);
    await publish(ADA);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
    await view.unmount();

    await startProcess(PRIVACY_LINK);
    await publish(SIGNED_OUT);
    await publish(ADA);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });
});
