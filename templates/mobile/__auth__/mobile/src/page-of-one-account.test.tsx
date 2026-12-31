import {
  Fragment,
  useEffect,
  useState,
  useSyncExternalStore,
  type PropsWithChildren,
  type ReactElement,
} from 'react';
import { Linking, Platform, Text, TextInput } from 'react-native';
import { act, fireEvent, screen } from '@testing-library/react-native';
import { router, Slot, Stack, useLocalSearchParams, type Href } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import type { ProductAuth } from './auth';

type Session = Pick<ProductAuth, 'accessToken' | 'ready' | 'sessionExpiredReason' | 'subject'>;

let mockOpenedLink: object = {};
let mockKeptRoute: object = {};
let mockLink: string | null = null;
let mockSession: Session = { ready: false };
const mockStored = new Map<string, string>();
const mockSessionListeners = new Set<() => void>();
const mockLinkListeners = new Set<(event: { url: string }) => void>();

function mockGuard() {
  return jest
    .requireActual<typeof import('@baukit/navigation')>('@baukit/navigation')
    .createRouteGuard(['/', '/profile', '/invitation']);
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
  setItemAsync: (key: string, value: string) => Promise.resolve(mockStored.set(key, value)),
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
jest.mock('./routes', () => ({
  parseAppRoute: mockGuard(),
  parseHeldPage: () => null,
  parseSignInReturn: mockGuard(),
  parseStoredRoute: mockGuard(),
}));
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
import { initializeI18n } from './localization/i18n';
import { flowOfOneAccount, pageOfOneAccount } from './page-of-one-account';
import { PRODUCT_NAME } from './product';

const ADA: Session = { ready: true, accessToken: 'token-of-ada', subject: 'ada' };
const BOB: Session = { ready: true, accessToken: 'token-of-bob', subject: 'bob' };
const SIGNED_OUT: Session = { ready: true };
const EXPIRED: Session = { ...SIGNED_OUT, sessionExpiredReason: 'refresh_rejected' };
const INVITATION = '/invitation?code=one-time-code';
const INVITATION_LINK = `${PRODUCT_NAME}:/${INVITATION}`;
const PROFILE_LINK = `${PRODUCT_NAME}://profile`;
const INVITED = 'Invitation one-time-code';
const STEP_MS = 10;
const SETTLE_MS = 200;

const requests: string[] = [];
const originalLocation = Object.getOwnPropertyDescriptor(window, 'location');

function Invitation(): ReactElement {
  const { code } = useLocalSearchParams();
  const { accessToken } = mockAuth.useSession();
  useEffect(() => {
    if (accessToken !== undefined) requests.push(`${String(code)} with ${accessToken}`);
  }, [accessToken, code]);
  return <Text>{`Invitation ${String(code)}`}</Text>;
}

function SetupStep(): ReactElement {
  const { step: name } = useLocalSearchParams();
  const [answer, setAnswer] = useState('');
  return (
    <>
      <Text>{`Step ${String(name)}`}</Text>
      <TextInput
        accessibilityLabel="Answer"
        accessibilityHint="Kept in all steps"
        value={answer}
        onChangeText={setAnswer}
      />
    </>
  );
}

function LayoutWithSetup(): ReactElement {
  return (
    <Stack
      screenLayout={(page) =>
        page.route.name === 'setup/[step]' ? flowOfOneAccount(page) : pageOfOneAccount(page)
      }
    />
  );
}

function LayoutInShellOfOneAccount(): ReactElement {
  const { subject } = mockAuth.useSession();
  return (
    <Stack
      layout={({ children }) => <Fragment key={subject ?? 'signed-out'}>{children}</Fragment>}
      screenLayout={pageOfOneAccount}
    />
  );
}

function LayoutBelowShellOfOneAccount(): ReactElement {
  const { subject } = mockAuth.useSession();
  return (
    <Fragment key={subject ?? 'signed-out'}>
      <Stack screenLayout={pageOfOneAccount} />
    </Fragment>
  );
}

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
{% if context.backend %}  'settings/activity': () => null,
  'settings/permissions': () => null,
{% endif %}  'delete-profile': showing('Delete profile screen'),
  invitation: Invitation,
  'invite/[code]': Invitation,
  terms: showing('Terms'),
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

/** Opens the app, also anew in the same process. The web build gets the address `link`. */
async function openApp(link: string | null, first: Session = SIGNED_OUT) {
  mockSession = { ready: false };
  mockLink = link;
  jest.spyOn(Linking, 'getInitialURL').mockImplementation(() => Promise.resolve(link));
  const path = link?.slice(`${PRODUCT_NAME}:/`.length) ?? '/';
  const { search } = new URL(path, 'https://app.example');
  Object.defineProperty(window, 'location', { configurable: true, value: { search } });
  const view = await renderRouter(app, { initialUrl: Platform.OS === 'web' ? path : null });
  await step(() => undefined);
  await publish(first);
  return view;
}

function startProcess(): void {
  const native = jest.requireActual<typeof import('react-native')>('react-native');
  jest.isolateModules(() => {
    jest.doMock('react-native', () => native);
    mockKeptRoute = jest.requireActual<typeof import('./kept-route')>('./kept-route');
    mockOpenedLink = jest.requireActual<typeof import('./opened-link')>('./opened-link');
  });
}

function tap(link: string): Promise<void> {
  return step(() => {
    for (const listener of mockLinkListeners) listener({ url: link });
  });
}

function go(route: string): Promise<void> {
  return step(() => {
    router.navigate(route as Href);
  });
}

beforeEach(() => {
  jest.useFakeTimers();
  mockStored.clear();
  requests.length = 0;
  startProcess();
});

afterEach(() => {
  if (originalLocation === undefined) Reflect.deleteProperty(window, 'location');
  else Object.defineProperty(window, 'location', originalLocation);
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe.each(['android', 'ios', 'web'] as const)('a page with a code on %s', (os) => {
  beforeEach(async () => {
    await initializeI18n('en');
    jest.replaceProperty(Platform, 'OS', os);
  });

  it.each([
    ['expired', EXPIRED],
    ['was signed out', SIGNED_OUT],
  ])('closes for the next account when the session %s', async (_how, ended) => {
    const first = await openApp(INVITATION_LINK);
    await publish(ADA);
    expect(screen.getByText(INVITED)).toBeOnTheScreen();
    expect(mockStored.size).toBe(0);
    await publish(ended);
    expect(screen.getByText('Sign-in screen')).toBeOnTheScreen();
    await publish(BOB);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
    await first.unmount();

    startProcess();
    await openApp(null);
    await publish(BOB);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
    expect(requests).toEqual(['one-time-code with token-of-ada']);
  });

  it('closes when another account follows directly, before it sends a request', async () => {
    await openApp(INVITATION_LINK);
    await publish(ADA);
    await publish(BOB);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
    expect(requests).toEqual(['one-time-code with token-of-ada']);
  });

  it('waits for the sign-in when the saved session is over at the start', async () => {
    await openApp(INVITATION_LINK, EXPIRED);
    await publish(BOB);
    expect(screen.getByText(INVITED)).toBeOnTheScreen();
  });

  it('goes along when the user chooses another account on it', async () => {
    await openApp(INVITATION_LINK);
    await publish(ADA);
    await publish(SIGNED_OUT);
    await go(INVITATION);
    expect(screen.getByText(INVITED)).toBeOnTheScreen();
    await publish(BOB);
    expect(screen.getByText(INVITED)).toBeOnTheScreen();
  });
});

describe.each(['android', 'ios'] as const)('a link to a page with a code on %s', (os) => {
  beforeEach(() => {
    jest.replaceProperty(Platform, 'OS', os);
  });

  it('opens again for the next account after another tap', async () => {
    await openApp(INVITATION_LINK);
    await publish(ADA);
    await publish(EXPIRED);
    await tap(INVITATION_LINK);
    await publish(BOB);
    expect(screen.getByText(INVITED)).toBeOnTheScreen();
  });
});

describe.each([
  ['reports the link again', true],
  ['reports no link', false],
])('a new activity during the sign-in that %s', (_name, reported) => {
  it.each([
    ['a page with a code', INVITATION_LINK, INVITED],
    ['a page behind the sign-in', PROFILE_LINK, 'Profile screen'],
  ])('still opens %s, for one account', async (_page, link, text) => {
    jest.replaceProperty(Platform, 'OS', 'android');
    const first = await openApp(link);
    await first.unmount();
    const second = await openApp(reported ? link : null);
    await publish(ADA);
    expect(screen.getByText(text)).toBeOnTheScreen();
    await publish(EXPIRED);
    await second.unmount();

    await openApp(null);
    await publish(BOB);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });
});

it('keeps the result of the deletion open after the account has ended', async () => {
  jest.replaceProperty(Platform, 'OS', 'ios');
  await openApp(null);
  await publish(ADA);
  await go('/delete-profile?from=mail');
  await publish(SIGNED_OUT);
  expect(screen.getByText('Delete profile screen')).toBeOnTheScreen();
});

describe('an invitation with the code in its path, below the terms, when another account follows', () => {
  beforeEach(async () => {
    jest.replaceProperty(Platform, 'OS', 'ios');
    await openApp(null);
    await publish(ADA);
    await go('/invite/first');
    await go('/terms');
    await publish(BOB);
    expect(screen.getByText('Terms')).toBeOnTheScreen();
  });

  it('is closed after Back', async () => {
    await step(() => {
      router.back();
    });
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
    expect(requests).toEqual(['first with token-of-ada']);
  });

  it('opens with a code of the new account', async () => {
    await step(() => {
      router.dismissTo('/invite/second' as Href);
    });
    expect(screen.getByText('Invitation second')).toBeOnTheScreen();
    expect(requests).toEqual(['first with token-of-ada', 'second with token-of-bob']);
    await publish(EXPIRED);
    expect(screen.getByText('Sign-in screen')).toBeOnTheScreen();
  });
});

describe('a flow with the step in its path', () => {
  beforeEach(async () => {
    jest.replaceProperty(Platform, 'OS', 'ios');
    mockSession = ADA;
    await renderRouter(
      { ...app, _layout: LayoutWithSetup, 'setup/[step]': SetupStep },
      { initialUrl: '/setup/name' },
    );
    await fireEvent.changeText(screen.getByLabelText('Answer'), 'typed in the first step');
    await go('/terms');
    await step(() => {
      router.dismissTo('/setup/goal' as Href);
    });
  });

  it('keeps the answers in the next step', () => {
    expect(screen.getByText('Step goal')).toBeOnTheScreen();
    expect(screen.getByLabelText('Answer')).toHaveDisplayValue('typed in the first step');
  });

  it.each([
    ['the session ends', SIGNED_OUT, 'Sign-in screen'],
    ['another account follows', BOB, 'Start screen'],
  ])('closes when %s', async (_when, session, text) => {
    await publish(session);
    expect(screen.getByText(text)).toBeOnTheScreen();
    expect(screen.queryByLabelText('Answer')).toBeNull();
  });
});

describe.each([
  ['in the layout of the navigator', LayoutInShellOfOneAccount],
  ['around the navigator', LayoutBelowShellOfOneAccount],
])('a page with a code below a shell that starts anew for each account, %s', (_where, layout) => {
  beforeEach(async () => {
    jest.replaceProperty(Platform, 'OS', 'ios');
    mockSession = SIGNED_OUT;
    await renderRouter({ ...app, _layout: layout }, { initialUrl: '/invite/first' });
    await publish(ADA);
    expect(screen.getByText('Invitation first')).toBeOnTheScreen();
  });

  it.each([
    ['the session ends', SIGNED_OUT, 'Sign-in screen'],
    ['another account follows', BOB, 'Start screen'],
  ])('closes when %s', async (_when, session, text) => {
    await publish(session);
    expect(screen.getByText(text)).toBeOnTheScreen();
    expect(requests).toEqual(['first with token-of-ada']);
  });

  it('opens with a code of the next account', async () => {
    await go('/terms');
    await publish(BOB);
    await step(() => {
      router.dismissTo('/invite/second' as Href);
    });
    expect(screen.getByText('Invitation second')).toBeOnTheScreen();
    expect(requests).toEqual(['first with token-of-ada', 'second with token-of-bob']);
  });
});
