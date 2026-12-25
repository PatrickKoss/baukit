import { StrictMode, type PropsWithChildren, type ReactElement } from 'react';
import { Linking, Platform, Text } from 'react-native';
import { act, screen } from '@testing-library/react-native';
import { router, Slot, useLocalSearchParams, type Href } from 'expo-router';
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
const mockLinkListeners = new Set<(event: { url: string }) => void>();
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
const PRIVACY_LINK = `${PRODUCT_NAME}://workspace/privacy`;
const PROFILE_LINK = `${PRODUCT_NAME}://profile`;
const SETTINGS_LINK = `${PRODUCT_NAME}://settings`;
const CALLBACK_LINK = `${PRODUCT_NAME}://${OIDC_REDIRECT_PATH}?code=code&state=state`;
const IN_TIME_MS = 20;
const SECOND_ACCOUNT: Session = { ready: true, accessToken: 'token-2', subject: 'subject-2' };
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
  '(tabs)/profile': showing('Profile screen'),
  '(tabs)/settings': showing('Settings screen'),
  '(tabs)/workspace/privacy': showing('Privacy screen'),
{% if context.backend %}  'settings/activity': () => null,
  'settings/permissions': () => null,
{% endif %}  'delete-profile': DeleteProfile,
  invitation: showing('Invitation screen'),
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

/** The app shell shows its own screen instead of the routes, as it does for the consent. */
function setOnboarding(shown: boolean): Promise<void> {
  return change(() => {
    mockShellReady = !shown;
  });
}

function open(route: Href): Promise<void> {
  return act(() => {
    router.replace(route);
  });
}

async function tapLink(link: string): Promise<void> {
  await act(() => {
    for (const listener of mockLinkListeners) listener({ url: link });
  });
  await pass(STEP_MS);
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
  jest.replaceProperty(Platform, 'OS', 'ios');
  nativeIntent.redirectSystemPath({ path: '/', initial: true });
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
    [CALLBACK_LINK, 'Start screen'],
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

  it('waits for the sign-in when there was no session', async () => {
    await startApp(os, PRIVACY_LINK);
    await setSession(SIGNED_OUT);
    await setSession({ ...SIGNED_OUT });
    expect(screen.getByText('Sign-in screen')).toBeOnTheScreen();
    await setSession(SIGNED_IN);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });

  it('opens for one account only', async () => {
    const first = await startApp(os, PRIVACY_LINK);
    await setSession(SIGNED_OUT);
    await setSession(SIGNED_IN);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
    await setSession(SIGNED_OUT);
    await setSession(SECOND_ACCOUNT);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
    await setSession(SIGNED_OUT);
    await first.unmount();
    await startApp(os, PRIVACY_LINK);
    await setSession(SECOND_ACCOUNT);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('stays closed when its session ended while the app had no screen', async () => {
    const first = await startApp(os, PRIVACY_LINK);
    await setSession(SIGNED_IN);
    await first.unmount();
    mockSession = { ready: false };
    await startApp(os, PRIVACY_LINK);
    await setSession(SIGNED_OUT);
    await setSession(SECOND_ACCOUNT);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('gives way to the return route of the sign-in screen', async () => {
    await startApp(os, PRIVACY_LINK);
    await open('/sign-in?returnTo=%2Fsettings');
    await setSession(SIGNED_IN);
    expect(screen.getByText('Settings screen')).toBeOnTheScreen();
  });

  it('is dropped by a sign-in on a screen that the user opened later', async () => {
    await startApp(os, PRIVACY_LINK);
    await setSession(SIGNED_OUT);
    await open('/invitation' as Href);
    await setSession(SIGNED_IN);
    expect(screen.getByText('Invitation screen')).toBeOnTheScreen();
    await open('/');
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
    await setSession(SIGNED_OUT);
    await setSession(SECOND_ACCOUNT);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('opens when the user tapped it on a screen that needs no session', async () => {
    await startApp(os, null);
    await setSession(SIGNED_OUT);
    await open('/invitation' as Href);
    await tapLink(PRIVACY_LINK);
    await setSession(SIGNED_IN);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });

  it('is gone when its account signed out during the onboarding', async () => {
    await startApp(os, PRIVACY_LINK);
    await setSession(SIGNED_OUT);
    await setOnboarding(true);
    await setSession(SIGNED_IN);
    await setSession(SIGNED_OUT);
    await setOnboarding(false);
    await setSession(SECOND_ACCOUNT);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('opens in strict mode', async () => {
    await startApp(os, PRIVACY_LINK, IN_TIME_MS, StrictMode);
    await setSession(SIGNED_IN);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });

  it('opens only for the start it came with', async () => {
    const first = await startApp(os, PRIVACY_LINK);
    await first.unmount();
    const second = await startApp(os, SETTINGS_LINK);
    await setSession(SIGNED_IN);
    expect(screen.getByText('Settings screen')).toBeOnTheScreen();
    await second.unmount();
    mockSession = { ready: false };
    await startApp(os, null);
    await setSession(SIGNED_IN);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });
});

describe.each(['android', 'ios'] as const)('a link that the running app receives on %s', (os) => {
  it('opens after the sign-in, the newest one and only once', async () => {
    await startApp(os, PRIVACY_LINK);
    await setSession(SIGNED_OUT);
    await tapLink(PROFILE_LINK);
    await tapLink(SETTINGS_LINK);
    await tapLink(CALLBACK_LINK);
    expect(screen.getByText('Sign-in screen')).toBeOnTheScreen();
    await setSession(SIGNED_IN);
    expect(screen.getByText('Settings screen')).toBeOnTheScreen();
    await setSession(SIGNED_OUT);
    await setSession(SECOND_ACCOUNT);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('opens at once with a session, and not again for the next account', async () => {
    await startApp(os, null);
    await setSession(SIGNED_IN);
    await tapLink(SETTINGS_LINK);
    expect(screen.getByText('Settings screen')).toBeOnTheScreen();
    await setSession(SIGNED_OUT);
    await setSession(SECOND_ACCOUNT);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('wins over an older return route and loses to a newer one', async () => {
    await startApp(os, null);
    await setSession(SIGNED_OUT);
    await open('/sign-in?returnTo=%2Fsettings');
    await tapLink(PRIVACY_LINK);
    await setSession(SIGNED_IN);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
    await setSession(SIGNED_OUT);
    await tapLink(PRIVACY_LINK);
    await open('/sign-in?returnTo=%2Fsettings');
    await setSession(SIGNED_IN);
    expect(screen.getByText('Settings screen')).toBeOnTheScreen();
  });
});

describe('a start link that Android reports after Expo Router stopped waiting', () => {
  it('opens when the session was restored before', async () => {
    await startApp('android', PRIVACY_LINK, LATE_MS);
    await setSession(SIGNED_IN);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
    await pass(LATE_MS);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });

  it('opens when the session is restored after', async () => {
    await startApp('android', PRIVACY_LINK, LATE_MS);
    await pass(LATE_MS);
    expect(screen.getByText('Sign-in screen')).toBeOnTheScreen();
    await setSession(SIGNED_IN);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });

  it('opens when the session and the link came before the first screen', async () => {
    mockShellReady = false;
    await startApp('android', PRIVACY_LINK, LATE_MS);
    await setSession(SIGNED_IN);
    await pass(LATE_MS);
    await change(() => {
      mockShellReady = true;
    });
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });

  it('stays on a screen that the user opened meanwhile', async () => {
    await startApp('android', PRIVACY_LINK, LATE_MS);
    await setSession(SIGNED_IN);
    await open('/settings');
    await pass(LATE_MS);
    expect(screen.getByText('Settings screen')).toBeOnTheScreen();
    await open('/');
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('stays on the start screen after the user came back to it', async () => {
    await startApp('android', PRIVACY_LINK, LATE_MS);
    await setSession(SIGNED_IN);
    await open('/settings');
    await open('/');
    await pass(LATE_MS);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('waits for the sign-in when there was no session', async () => {
    await startApp('android', PRIVACY_LINK, LATE_MS);
    await setSession(SIGNED_OUT);
    await pass(LATE_MS);
    await setSession(SIGNED_IN);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });

  it('stays closed when another account followed its account directly during the onboarding', async () => {
    mockShellReady = false;
    await startApp('android', PRIVACY_LINK, LATE_MS);
    await setSession(SIGNED_IN);
    await pass(LATE_MS);
    await setSession(SECOND_ACCOUNT);
    await setOnboarding(false);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('stays closed when its account signed out before', async () => {
    await startApp('android', PRIVACY_LINK, LATE_MS);
    await setSession(SIGNED_IN);
    await setSession(SIGNED_OUT);
    await pass(LATE_MS);
    await setSession(SECOND_ACCOUNT);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });
});
