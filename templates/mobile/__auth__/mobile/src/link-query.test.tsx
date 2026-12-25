import { useEffect, type PropsWithChildren, type ReactElement } from 'react';
import { Linking, Platform, Text } from 'react-native';
import { act } from '@testing-library/react-native';
import { Slot, useLocalSearchParams } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import type { ProductAuth } from './auth';

type Session = Pick<ProductAuth, 'accessToken' | 'ready' | 'subject'>;

let mockLink: string | null = null;
let mockSession: Session = { ready: false };
let mockNavigatorShown = true;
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
  addEventListener: () => ({ remove: () => undefined }),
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
  AuthenticatedLocalDataProvider: ({ children }: PropsWithChildren) =>
    jest
      .requireActual<typeof import('react')>('react')
      .useSyncExternalStore(mockSubscribe, () => mockNavigatorShown)
      ? children
      : null,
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

const RESTORING: Session = { ready: false };
const SIGNED_OUT: Session = { ready: true };
const SIGNED_IN: Session = { ready: true, accessToken: 'token', subject: 'subject' };
const SECOND_ACCOUNT: Session = { ready: true, accessToken: 'token-2', subject: 'subject-2' };
const IN_TIME_MS = 20;
const LATE_MS = 400;
const SETTLE_MS = 600;
const STEP_MS = 10;

const redeem = jest.fn<undefined, [code: unknown, state: unknown]>();
let links = 0;

function RedeemScreen(): ReactElement {
  const { code, state } = useLocalSearchParams();
  useEffect(() => {
    redeem(code, state);
  }, [code, state]);
  return <Text>Redeem screen</Text>;
}

const app = {
  _layout: RootLayout,
  '+native-intent': nativeIntent,
  '(auth)/_layout': Slot,
  '(auth)/sign-in': () => <Text>Sign-in screen</Text>,
  '(tabs)/_layout': Slot,
  '(tabs)/index': () => <Text>Start screen</Text>,
  '(tabs)/workspace/privacy': RedeemScreen,
{% if context.backend %}  'settings/activity': () => null,
  'settings/permissions': () => null,
{% endif %}  'delete-profile': RedeemScreen,
};

async function pass(milliseconds: number): Promise<void> {
  for (let passed = 0; passed < milliseconds; passed += STEP_MS) {
    await act(async () => {
      await jest.advanceTimersByTimeAsync(STEP_MS);
    });
  }
}

async function update(session: Session, navigatorShown = true): Promise<void> {
  await act(() => {
    mockSession = session;
    mockNavigatorShown = navigatorShown;
    for (const listener of mockListeners) listener();
  });
  await pass(SETTLE_MS);
}

/** A start without a link clears what the module remembers of the test before. */
function forgetLinks(): void {
  jest.replaceProperty(Platform, 'OS', 'ios');
  nativeIntent.redirectSystemPath({ path: '/', initial: true });
}

/** Starts the app with a link that no test used before, and returns its code. */
async function startApp(os: 'android' | 'ios', page: string, answerMs: number): Promise<string> {
  links += 1;
  const code = `code-${String(links)}`;
  const link = `${PRODUCT_NAME}://${page}?code=${code}&state=nonce#fragment`;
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
  await renderRouter(app, { initialUrl: null });
  await pass(SETTLE_MS);
  return code;
}

beforeEach(() => {
  jest.useFakeTimers();
  redeem.mockClear();
  forgetLinks();
  mockSession = RESTORING;
  mockNavigatorShown = true;
});

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
});

interface Start {
  readonly before?: Session;
  readonly navigatorHidden?: boolean;
  readonly steps: readonly (readonly [session: Session, navigatorShown?: boolean])[];
}

const starts: Record<string, Start> = {
  'the session is there before the first screen': { before: SIGNED_IN, steps: [] },
  'the session is there before the navigator': {
    before: SIGNED_IN,
    navigatorHidden: true,
    steps: [[SIGNED_IN]],
  },
  'the app restores the session after the navigator': { steps: [[SIGNED_IN]] },
  'the app restores the session before the navigator': {
    navigatorHidden: true,
    steps: [[SIGNED_IN, false], [SIGNED_IN]],
  },
  'the session and the navigator come together': { navigatorHidden: true, steps: [[SIGNED_IN]] },
  'the navigator hides while the session comes': {
    steps: [[RESTORING, false], [SIGNED_IN, false], [SIGNED_IN]],
  },
  'the navigator hides as the app restores the session': {
    steps: [[SIGNED_IN, false], [SIGNED_IN]],
  },
  'the navigator hides as the user signs in': {
    steps: [[SIGNED_OUT], [SIGNED_IN, false], [SIGNED_IN]],
  },
  'the user signs in': { steps: [[SIGNED_OUT], [SIGNED_IN]] },
  'the user signs in before the navigator': {
    navigatorHidden: true,
    steps: [[SIGNED_OUT, false], [SIGNED_IN, false], [SIGNED_IN]],
  },
};

const timings = [
  ['android', 'in time', IN_TIME_MS],
  ['android', 'late', LATE_MS],
  ['ios', 'in time', IN_TIME_MS],
] as const;

describe.each(timings)('a start link with a code on %s that comes %s', (os, _timing, answerMs) => {
  describe.each(['delete-profile', 'workspace/privacy'])('for %s', (page) => {
    it.each(Object.entries(starts))('redeems the code once when %s', async (_name, start) => {
      mockSession = start.before ?? RESTORING;
      mockNavigatorShown = start.navigatorHidden !== true;
      const code = await startApp(os, page, answerMs);
      for (const [session, navigatorShown] of start.steps) await update(session, navigatorShown);
      expect(redeem.mock.calls).toEqual([[code, 'nonce']]);

      await update(SIGNED_OUT);
      await update(SECOND_ACCOUNT);
      expect(redeem.mock.calls).toEqual([[code, 'nonce']]);
    });
  });
});
