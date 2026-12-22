import { StrictMode, type PropsWithChildren, type ReactElement } from 'react';
import { Linking, Platform, Text } from 'react-native';
import { act, screen } from '@testing-library/react-native';
import { router, Slot, useLocalSearchParams } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import type { ProductAuth } from './auth';

type Session = Pick<ProductAuth, 'accessToken' | 'ready' | 'subject'>;

let mockLink: string | null = null;
let mockSession: Session = { ready: false };
let mockShellReady = true;
const mockListeners = new Set<() => void>();
const mockSubscribe = (listener: () => void) => {
  mockListeners.add(listener);
  return () => mockListeners.delete(listener);
};
jest.mock('expo-linking', () => ({
  ...jest.requireActual<typeof import('expo-linking')>('expo-linking'),
  createURL: (path: string) =>
    `${jest.requireActual<typeof import('./product')>('./product').PRODUCT_NAME}://${path}`,
  getLinkingURL: () => mockLink,
}));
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
  AppShell: ({ children }: PropsWithChildren) =>
    jest
      .requireActual<typeof import('react')>('react')
      .useSyncExternalStore(mockSubscribe, () => mockShellReady)
      ? children
      : null,
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

import RootLayout from '../app/_layout';
import * as nativeIntent from '../app/+native-intent';
import { OIDC_REDIRECT_PATH, PRODUCT_NAME } from './product';

const SIGNED_IN: Session = { ready: true, accessToken: 'token', subject: 'subject' };
const SIGNED_OUT: Session = { ready: true };
const IN_TIME_MS = 20;
const LATE_MS = 400;
const STEP_MS = 10;

function showing(text: string) {
  return (): ReactElement => <Text>{text}</Text>;
}

function DeleteProfile(): ReactElement {
  const { from } = useLocalSearchParams();
  return <Text>{`Delete profile from ${String(from)}`}</Text>;
}

const app = {
  _layout: RootLayout,
  '+native-intent': nativeIntent,
  '(auth)/_layout': Slot,
  '(auth)/sign-in': showing('Sign-in screen'),
  '(tabs)/_layout': Slot,
  '(tabs)/index': showing('Start screen'),
  '(tabs)/settings': showing('Settings screen'),
  '(tabs)/workspace/privacy': showing('Privacy screen'),
  'delete-profile': DeleteProfile,
};

async function pass(milliseconds: number): Promise<void> {
  for (let passed = 0; passed < milliseconds; passed += STEP_MS) {
    await act(async () => {
      await jest.advanceTimersByTimeAsync(STEP_MS);
    });
  }
}

async function change(update: () => void): Promise<void> {
  await act(() => {
    update();
    for (const listener of mockListeners) listener();
  });
}

function setSession(session: Session): Promise<void> {
  return change(() => {
    mockSession = session;
  });
}

function open(route: Parameters<typeof router.replace>[0]): Promise<void> {
  return act(() => {
    router.replace(route);
  });
}

/** iOS has the link at once. Android answers later, and Expo Router waits 150 ms for it. */
async function startApp(
  os: 'android' | 'ios',
  link: string | null,
  answerMs = IN_TIME_MS,
  wrapper?: typeof StrictMode,
) {
  jest.replaceProperty(Platform, 'OS', os);
  mockLink = link;
  jest.spyOn(Linking, 'getInitialURL').mockImplementation(
    () =>
      new Promise((resolve) => {
        setTimeout(() => {
          resolve(link);
        }, answerMs);
      }),
  );
  const view = await renderRouter(app, {
    initialUrl: null,
    ...(wrapper === undefined ? {} : { wrapper }),
  });
  await pass(200);
  return view;
}

beforeEach(() => {
  mockSession = { ready: false };
  mockShellReady = true;
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe.each(['android', 'ios'] as const)('a link that starts the app on %s', (os) => {
  it.each([
    [`${PRODUCT_NAME}://workspace/privacy`, 'Privacy screen'],
    [`${PRODUCT_NAME}:///workspace/privacy`, 'Privacy screen'],
    [`${PRODUCT_NAME}://settings?from=mail`, 'Settings screen'],
    [null, 'Start screen'],
    [`${PRODUCT_NAME}://${OIDC_REDIRECT_PATH}?code=code&state=state`, 'Start screen'],
  ])('%s shows the %s once the session is restored', async (link, text) => {
    await startApp(os, link);
    expect(screen.getByText('Sign-in screen')).toBeOnTheScreen();
    await setSession(SIGNED_IN);
    expect(screen.getByText(text)).toBeOnTheScreen();
  });

  it('keeps its query on a screen that needs no session', async () => {
    await startApp(os, `${PRODUCT_NAME}://delete-profile?from=mail`);
    expect(screen.getByText('Delete profile from mail')).toBeOnTheScreen();
    await setSession(SIGNED_IN);
    expect(screen.getByText('Delete profile from mail')).toBeOnTheScreen();
  });

  it('shows the start screen for a later sign-in when there was no session', async () => {
    await startApp(os, `${PRODUCT_NAME}://workspace/privacy`);
    await setSession(SIGNED_OUT);
    await setSession(SIGNED_IN);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('gives way to the return route of the sign-in screen', async () => {
    await startApp(os, `${PRODUCT_NAME}://workspace/privacy`);
    await open('/sign-in?returnTo=%2Fsettings');
    await setSession(SIGNED_IN);
    expect(screen.getByText('Settings screen')).toBeOnTheScreen();
  });

  it('opens in strict mode', async () => {
    await startApp(os, `${PRODUCT_NAME}://workspace/privacy`, IN_TIME_MS, StrictMode);
    await setSession(SIGNED_IN);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });

  it('opens only for the start it came with', async () => {
    const first = await startApp(os, `${PRODUCT_NAME}://workspace/privacy`);
    await first.unmount();
    const second = await startApp(os, `${PRODUCT_NAME}://settings`);
    await setSession(SIGNED_IN);
    expect(screen.getByText('Settings screen')).toBeOnTheScreen();
    await second.unmount();
    mockSession = { ready: false };
    await startApp(os, null);
    await setSession(SIGNED_IN);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });
});

describe('a start link that Android reports after Expo Router stopped waiting', () => {
  const link = `${PRODUCT_NAME}://workspace/privacy`;

  it('opens when the session was restored before', async () => {
    await startApp('android', link, LATE_MS);
    await setSession(SIGNED_IN);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
    await pass(LATE_MS);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });

  it('opens when the session is restored after', async () => {
    await startApp('android', link, LATE_MS);
    await pass(LATE_MS);
    expect(screen.getByText('Sign-in screen')).toBeOnTheScreen();
    await setSession(SIGNED_IN);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });

  it('opens when the session and the link came before the first screen', async () => {
    mockShellReady = false;
    await startApp('android', link, LATE_MS);
    await setSession(SIGNED_IN);
    await pass(LATE_MS);
    await change(() => {
      mockShellReady = true;
    });
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });

  it('stays on a screen that the user opened meanwhile', async () => {
    await startApp('android', link, LATE_MS);
    await setSession(SIGNED_IN);
    await open('/settings');
    await pass(LATE_MS);
    expect(screen.getByText('Settings screen')).toBeOnTheScreen();
    await open('/');
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('stays on the start screen after the user came back to it', async () => {
    await startApp('android', link, LATE_MS);
    await setSession(SIGNED_IN);
    await open('/settings');
    await open('/');
    await pass(LATE_MS);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('opens nothing for a later sign-in when there was no session', async () => {
    await startApp('android', link, LATE_MS);
    await setSession(SIGNED_OUT);
    await pass(LATE_MS);
    await setSession(SIGNED_IN);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });
});
