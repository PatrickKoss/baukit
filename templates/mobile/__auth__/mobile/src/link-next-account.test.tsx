import {
  createContext,
  createElement,
  startTransition,
  useContext,
  useEffect,
  useState,
  type PropsWithChildren,
  type ReactElement,
} from 'react';
import { Linking, Platform, Text } from 'react-native';
import { act, screen } from '@testing-library/react-native';
import { Slot } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import type { ProductAuth } from './auth';

type Session = Pick<ProductAuth, 'accessToken' | 'ready' | 'subject'>;

let mockOpenedLink: object = {};
const mockLinkListeners = new Set<(event: { url: string }) => void>();
let mockSetSession: (session: Session) => void = () => undefined;

const SessionContext = createContext<Session>({ ready: false });

const mockAuth = {
  Provider({ children }: PropsWithChildren): ReactElement {
    const [session, setSession] = useState<Session>({ ready: false });
    useEffect(() => {
      mockSetSession = setSession;
    }, []);
    return createElement(SessionContext.Provider, { value: session }, children);
  },
  useSession: (): Session => useContext(SessionContext),
};

jest.mock('expo-linking', () => ({
  ...jest.requireActual<typeof import('expo-linking')>('expo-linking'),
  createURL: (path: string) =>
    `${jest.requireActual<typeof import('./product')>('./product').PRODUCT_NAME}://${path}`,
  getLinkingURL: () => null,
  addEventListener: (_type: 'url', listener: (event: { url: string }) => void) => {
    mockLinkListeners.add(listener);
    return { remove: () => mockLinkListeners.delete(listener) };
  },
}));
jest.mock(
  './opened-link',
  () => new Proxy({}, { get: (_target, name): unknown => Reflect.get(mockOpenedLink, name) }),
);
jest.mock('./auth', () => ({
  AuthProvider: (props: PropsWithChildren) => mockAuth.Provider(props),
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
import * as nativeIntent from '../app/+native-intent';
import { PRODUCT_NAME } from './product';

const ADA: Session = { ready: true, accessToken: 'token-of-ada', subject: 'ada' };
const BOB: Session = { ready: true, accessToken: 'token-of-bob', subject: 'bob' };
const SIGNED_OUT: Session = { ready: true };
const PRIVACY_LINK = `${PRODUCT_NAME}://workspace/privacy`;
const SETTINGS_LINK = `${PRODUCT_NAME}://settings`;
const PROFILE_LINK = `${PRODUCT_NAME}://profile`;
const AT_ONCE_MS = 20;
const LATE_MS = 400;
const STEP_MS = 10;

/** Loads the memory of the opened links as a new process does, with nothing left of an earlier link. */
function startProcess(): void {
  const native = jest.requireActual<typeof import('react-native')>('react-native');
  jest.isolateModules(() => {
    jest.doMock('react-native', () => native);
    mockOpenedLink = jest.requireActual<typeof import('./opened-link')>('./opened-link');
  });
}

async function pass(milliseconds: number): Promise<void> {
  for (let passed = 0; passed < milliseconds; passed += STEP_MS) {
    await act(async () => {
      await jest.advanceTimersByTimeAsync(STEP_MS);
    });
  }
}

function showing(text: string) {
  return (): ReactElement => <Text>{text}</Text>;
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
{% endif %}};

/** Opens the activity, also anew in the same process. Android then reports a used link again. */
async function openActivity(answerMs = AT_ONCE_MS, link: string | null = PRIVACY_LINK) {
  jest.spyOn(Linking, 'getInitialURL').mockImplementation(
    () =>
      new Promise((resolve) => {
        setTimeout(() => {
          resolve(link);
        }, answerMs);
      }),
  );
  const view = await renderRouter(app, { initialUrl: null });
  await pass(200);
  return view;
}

function setSession(session: Session): Promise<void> {
  return act(() => {
    mockSetSession(session);
  });
}

function setSessionInTransition(session: Session): Promise<void> {
  return act(() => {
    startTransition(() => {
      mockSetSession(session);
    });
  });
}

async function tapLink(link: string): Promise<void> {
  await act(() => {
    for (const listener of mockLinkListeners) listener({ url: link });
  });
  await pass(STEP_MS);
}

beforeEach(() => {
  jest.replaceProperty(Platform, 'OS', 'android');
  startProcess();
});

afterEach(() => {
  jest.restoreAllMocks();
});

it('opens the link for the first account of a new process', async () => {
  await openActivity();
  await setSession(ADA);
  await pass(LATE_MS);
  expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
});

it.each([
  ['at once', AT_ONCE_MS],
  ['late', LATE_MS],
])('opens the link again %s for the same session after Back closed the app', async (_when, ms) => {
  const first = await openActivity();
  await setSession(ADA);
  await first.unmount();

  await openActivity(ms);
  await setSession(ADA);
  await pass(LATE_MS);
  expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
});

it('opens a link of an earlier session when the next account taps it in the running app', async () => {
  const first = await openActivity();
  await setSession(ADA);
  await setSession(SIGNED_OUT);
  await first.unmount();

  await openActivity();
  await setSession(BOB);
  expect(screen.getByText('Start screen')).toBeOnTheScreen();
  await tapLink(PRIVACY_LINK);
  expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
});

describe.each([
  ['directly', setSession],
  ['in a transition', setSessionInTransition],
])('when another account follows %s', (_how, setNext) => {
  it.each([
    ['at once', AT_ONCE_MS],
    ['late', LATE_MS],
  ])('keeps the link closed that Android reports again %s', async (_when, answerMs) => {
    const first = await openActivity();
    await setSession(ADA);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
    await setNext(BOB);
    await first.unmount();

    await openActivity(answerMs);
    await setSession(BOB);
    await pass(LATE_MS);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });
});

describe('a start link and a link that the running app received', () => {
  it.each([
    ['the start link at once', PRIVACY_LINK, AT_ONCE_MS],
    ['the start link late', PRIVACY_LINK, LATE_MS],
    ['the later link at once', SETTINGS_LINK, AT_ONCE_MS],
    ['the later link late', SETTINGS_LINK, LATE_MS],
  ])('stay closed for the next account when Android reports %s', async (_name, link, answerMs) => {
    const first = await openActivity();
    await setSession(ADA);
    await tapLink(SETTINGS_LINK);
    expect(screen.getByText('Settings screen')).toBeOnTheScreen();
    await setSession(SIGNED_OUT);
    await first.unmount();

    await openActivity(answerMs, link);
    await setSession(BOB);
    await pass(LATE_MS);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('leave the start link closed when the next account opened another one', async () => {
    const first = await openActivity();
    await setSession(ADA);
    await setSession(SIGNED_OUT);
    await setSession(BOB);
    await tapLink(SETTINGS_LINK);
    await first.unmount();

    await openActivity();
    await setSession(BOB);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });

  it('open again when the user taps them again', async () => {
    const first = await openActivity();
    await setSession(ADA);
    await tapLink(SETTINGS_LINK);
    await tapLink(PRIVACY_LINK);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();

    await setSession(SIGNED_OUT);
    await tapLink(PRIVACY_LINK);
    await first.unmount();
    await openActivity();
    await setSession(BOB);
    expect(screen.getByText('Privacy screen')).toBeOnTheScreen();
  });

  it.each([
    ['a link', 'the start link at once', PRIVACY_LINK, PRIVACY_LINK, AT_ONCE_MS],
    ['a link', 'the start link late', PRIVACY_LINK, PRIVACY_LINK, LATE_MS],
    ['a link', 'the later link at once', PRIVACY_LINK, SETTINGS_LINK, AT_ONCE_MS],
    ['a link', 'the later link late', PRIVACY_LINK, SETTINGS_LINK, LATE_MS],
    ['a link', 'no link at once', PRIVACY_LINK, null, AT_ONCE_MS],
    ['a link', 'no link late', PRIVACY_LINK, null, LATE_MS],
    ['the icon', 'no link at once', null, null, AT_ONCE_MS],
    ['the icon', 'no link late', null, null, LATE_MS],
  ])(
    'open only the newer one after a start from %s when Android reports %s before the sign-in',
    async (_start, _name, startLink, link, answerMs) => {
      const first = await openActivity(AT_ONCE_MS, startLink);
      await setSession(SIGNED_OUT);
      await tapLink(SETTINGS_LINK);
      await first.unmount();

      const second = await openActivity(answerMs, link);
      await setSession(SIGNED_OUT);
      await pass(LATE_MS);
      await setSession(ADA);
      expect(screen.getByText('Settings screen')).toBeOnTheScreen();
      await setSession(SIGNED_OUT);
      await second.unmount();

      for (const used of [startLink, SETTINGS_LINK].filter((link) => link !== null)) {
        const next = await openActivity(answerMs, used);
        await setSession(BOB);
        await pass(LATE_MS);
        expect(screen.getByText('Start screen')).toBeOnTheScreen();
        await setSession(SIGNED_OUT);
        await next.unmount();
      }
    },
  );

  it('give way to a new start link', async () => {
    const first = await openActivity();
    await setSession(SIGNED_OUT);
    await tapLink(SETTINGS_LINK);
    await first.unmount();

    await openActivity(AT_ONCE_MS, PROFILE_LINK);
    await setSession(ADA);
    expect(screen.getByText('Profile screen')).toBeOnTheScreen();
  });

  it('open only the newer one after the sign-in', async () => {
    const first = await openActivity();
    await setSession(SIGNED_OUT);
    await tapLink(SETTINGS_LINK);
    await setSession(ADA);
    expect(screen.getByText('Settings screen')).toBeOnTheScreen();
    await setSession(SIGNED_OUT);
    await first.unmount();

    await openActivity();
    await setSession(BOB);
    expect(screen.getByText('Start screen')).toBeOnTheScreen();
  });
});
