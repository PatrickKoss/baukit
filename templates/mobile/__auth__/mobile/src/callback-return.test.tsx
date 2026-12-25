import type { PropsWithChildren, ReactElement } from 'react';
import { Linking, Platform, Text } from 'react-native';
import { act, screen } from '@testing-library/react-native';
import { router, Slot, type Href } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import type { ProductAuth } from './auth';

type Session = Pick<ProductAuth, 'accessToken' | 'ready' | 'subject'>;

let mockLink: string | null = null;
let mockSession: Session = { ready: false };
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

const SIGNED_OUT: Session = { ready: true };
const SIGNED_IN: Session = { ready: true, accessToken: 'token', subject: 'subject' };
const SECOND_ACCOUNT: Session = { ready: true, accessToken: 'token-2', subject: 'subject-2' };
const RETURN_TO_SETTINGS = '/sign-in?returnTo=%2Fsettings';
const CALLBACK_LINK = `${PRODUCT_NAME}://${OIDC_REDIRECT_PATH}?code=code&state=state`;
{% if context.auth_clerk %}const CLERK_CALLBACK_LINK =
  'clerk://dev.baukit.app.hosted-callback?created_session_id=session&rotating_token_nonce=nonce&state=state';
const callbacks = [CALLBACK_LINK, CLERK_CALLBACK_LINK];
{% else %}const callbacks = [CALLBACK_LINK];
{% endif %}const PRIVACY_LINK = `${PRODUCT_NAME}://workspace/privacy`;
const STEP_MS = 10;
const SETTLE_MS = 200;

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

function publish(session: Session): void {
  mockSession = session;
  for (const listener of mockListeners) listener();
}

function receive(link: string): void {
  for (const listener of mockLinkListeners) listener({ url: link });
}

async function step(update: () => void): Promise<void> {
  await act(() => {
    update();
  });
  await pass(SETTLE_MS);
}

async function startApp(os: 'android' | 'ios', link: string | null): Promise<void> {
  jest.replaceProperty(Platform, 'OS', os);
  mockLink = link;
  jest.spyOn(Linking, 'getInitialURL').mockResolvedValue(link);
  await renderRouter(app, { initialUrl: null });
  await pass(SETTLE_MS);
}

async function openSignIn(route: Href): Promise<void> {
  await step(() => {
    router.replace(route);
  });
  expect(screen.getByText('Sign-in screen')).toBeOnTheScreen();
}

beforeEach(() => {
  jest.useFakeTimers();
  jest.replaceProperty(Platform, 'OS', 'ios');
  nativeIntent.redirectSystemPath({ path: '/', initial: true });
  mockSession = SIGNED_OUT;
});

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
});

const signInScreens: Record<string, () => Promise<void>> = {
  'the start of the app': () => openSignIn(RETURN_TO_SETTINGS),
  'a screen on top of it': async () => {
    await step(() => {
      router.push('/delete-profile');
    });
    await openSignIn(RETURN_TO_SETTINGS);
  },
};

describe.each(['android', 'ios'] as const)('a sign-in with a return route on %s', (os) => {
  describe.each(Object.entries(signInScreens))('from %s', (_name, open) => {
    beforeEach(async () => {
      await startApp(os, null);
      await open();
    });

    it.each(callbacks)('opens the route after the callback %s', async (callback) => {
      await step(() => {
        receive(callback);
      });
      expect(screen.getByText('Sign-in screen')).toBeOnTheScreen();
      await step(() => {
        publish(SIGNED_IN);
      });
      expect(screen.getByText('Settings screen')).toBeOnTheScreen();
    });

    it.each(callbacks)('opens the route when the session comes with %s', async (callback) => {
      await step(() => {
        receive(callback);
        publish(SIGNED_IN);
      });
      expect(screen.getByText('Settings screen')).toBeOnTheScreen();
    });

    it.each(callbacks)(
      'opens the route when the session comes right after %s',
      async (callback) => {
        await act(() => {
          receive(callback);
        });
        await step(() => {
          publish(SIGNED_IN);
        });
        expect(screen.getByText('Settings screen')).toBeOnTheScreen();
      },
    );
  });

  it('opens the route when the app started with the link of a public screen', async () => {
    await startApp(os, `${PRODUCT_NAME}://delete-profile`);
    expect(screen.getByText('Delete profile screen')).toBeOnTheScreen();
    await openSignIn('/sign-in?returnTo=%2Fdelete-profile');
    await step(() => {
      receive(CALLBACK_LINK);
    });
    await step(() => {
      publish(SIGNED_IN);
    });
    expect(screen.getByText('Delete profile screen')).toBeOnTheScreen();
  });

  it('keeps the route after a sign-in that the user cancelled', async () => {
    await startApp(os, null);
    await openSignIn(RETURN_TO_SETTINGS);
    await step(() => {
      publish({ ...SIGNED_OUT });
    });
    await step(() => {
      receive(CALLBACK_LINK);
    });
    await step(() => {
      publish(SIGNED_IN);
    });
    expect(screen.getByText('Settings screen')).toBeOnTheScreen();
  });

  it('drops the route when the user leaves the sign-in screen', async () => {
    await startApp(os, null);
    await step(() => {
      router.push('/delete-profile');
    });
    await step(() => {
      router.push(RETURN_TO_SETTINGS);
    });
    expect(screen.getByText('Sign-in screen')).toBeOnTheScreen();
    await step(() => {
      router.back();
    });
    expect(screen.getByText('Delete profile screen')).toBeOnTheScreen();
    await openSignIn('/sign-in');
    await step(() => {
      receive(CALLBACK_LINK);
    });
    await step(() => {
      publish(SIGNED_IN);
    });
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('opens the route for one account only', async () => {
    await startApp(os, null);
    await openSignIn(RETURN_TO_SETTINGS);
    for (const [session, text] of [
      [SIGNED_IN, 'Settings screen'],
      [SECOND_ACCOUNT, 'Start screen'],
    ] as const) {
      await step(() => {
        receive(CALLBACK_LINK);
      });
      await step(() => {
        publish(session);
      });
      expect(screen.getByText(text)).toBeOnTheScreen();
      await step(() => {
        publish(SIGNED_OUT);
      });
    }
  });

  it('gives way to a link that came before the callback', async () => {
    await startApp(os, null);
    await openSignIn(RETURN_TO_SETTINGS);
    await step(() => {
      receive(PRIVACY_LINK);
    });
    await step(() => {
      receive(CALLBACK_LINK);
    });
    await step(() => {
      publish(SIGNED_IN);
    });
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });
});
