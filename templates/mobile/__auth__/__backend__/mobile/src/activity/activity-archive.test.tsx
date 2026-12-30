import type { RefObject } from 'react';
import { AppState, type AppStateStatus } from 'react-native';
import { act, cleanup, fireEvent, screen, waitFor } from '@testing-library/react-native';
import type { ActivityEntry } from '@baukit/api-runtime/activity';
import { router, Stack } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import ActivityRoute from '../../app/settings/activity';
import { initializeI18n } from '../localization/i18n';
import { activityAnswer } from '../test/activity-api';
import { FakeApi, refusal } from '../test/permissions-api';
import { untranslated } from '../test/untranslated';

const mockFetch = jest.fn<unknown, unknown[]>();
const mockSignIn = jest.fn<Promise<unknown>, unknown[]>();
let mockSubject = 'alice';
jest.mock('./options', () => ({ ACTIVITY_PAGE: { archive: true } }));
jest.mock('../api', () => ({
  apiFetch: Object.assign((...request: unknown[]) => mockFetch(...request), { accountBound: true }),
}));
const mockFocus = jest.fn<undefined, [RefObject<{ props: { children?: unknown } } | null>]>();
const mockAnnounce = jest.fn<undefined, [string]>();
jest.mock('@baukit/a11y-core', () => ({
  ...jest.requireActual<typeof import('@baukit/a11y-core')>('@baukit/a11y-core'),
  announce: (text: string) => {
    mockAnnounce(text);
  },
  focusAccessibilityElement: (target: Parameters<typeof mockFocus>[0]) => {
    mockFocus(target);
  },
}));
jest.mock('../auth', () => ({
  authClient: { session: () => ({ accessToken: mockSubject }) },
  useAuth: () => ({
    subject: mockSubject,
    signIn: (...request: unknown[]) => mockSignIn(...request),
  }),
}));
jest.mock('../theme', () => {
  const theme = jest.requireActual<typeof import('../theme')>('../theme');
  return { ...theme, useTheme: () => ({ mode: 'dark', theme: theme.createTheme('light') }) };
});
jest.mock('expo-clipboard', () => ({ setStringAsync: jest.fn() }));

import { confirmApiSession } from '../api-session';

const FEED = 'GET /me/activity';
const LIST = 'GET /me/activity/archive-requests';
const ASK = 'POST /me/activity/archive-requests';
const RESULT = 'GET /me/activity/archive-requests/request-1/result';
const DAY_MS = 86_400_000;
const PERIOD = 'January 1, 2026 to January 31, 2026';

const startOf = (day: string): string => new Date(`${day}T00:00:00`).toISOString();
const entry = (label: string, days: number): ActivityEntry => ({
  id: label.toLowerCase(),
  occurredAt: new Date(Date.now() - days * DAY_MS).toISOString(),
  action: 'item.created',
  outcome: 'succeeded',
  actor: { kind: 'self' },
  via: { kind: 'session' },
  target: { kind: 'item', id: label, label },
  count: 1,
});
const request = (state: string, change: Readonly<Record<string, unknown>> = {}) => ({
  id: 'request-1',
  from: startOf('2026-01-01'),
  to: startOf('2026-02-01'),
  createdAt: new Date().toISOString(),
  state,
  ...(state === 'ready' ? { expiresAt: new Date(Date.now() + 7 * DAY_MS).toISOString() } : {}),
  ...change,
});
const page = (items: readonly unknown[], nextCursor: string | null = null) => ({
  status: 200,
  body: { items, nextCursor },
});

let api: FakeApi;
let appStateListeners: ((state: AppStateStatus) => void)[] = [];

function serve(entries: readonly ActivityEntry[]): void {
  const next = new FakeApi();
  next.set(FEED, activityAnswer(entries));
  api = next;
  mockFetch.mockImplementation((...call) => next.fetch(...(call as Parameters<FakeApi['fetch']>)));
  listRequests();
}

function listRequests(...items: readonly unknown[]): void {
  api.setUnlisted(LIST, { status: 200, body: { items } });
}

async function signIn(subject: string): Promise<void> {
  await act(() => {
    mockSubject = subject;
    confirmApiSession({ accessToken: subject, profileId: subject });
  });
}

async function openPage(address = '/settings/activity') {
  const view = renderRouter(
    { _layout: () => <Stack />, index: () => null, 'settings/activity': ActivityRoute },
    { initialUrl: address },
  );
  await view;
  await screen.findByRole('button', { name: /^(?:Ask for the entries|Aktivität anfordern)$/u });
  return view;
}

const press = async (name: RegExp | string): Promise<void> => {
  await fireEvent.press(screen.getByRole('button', { name }));
};
const fill = async (from: string, to: string): Promise<void> => {
  await fireEvent.changeText(screen.getByLabelText(/^(?:First day|Erster Tag)$/u), from);
  await fireEvent.changeText(screen.getByLabelText(/^(?:Last day|Letzter Tag)$/u), to);
};
async function ask(): Promise<void> {
  await fill('2026-01-01', '2026-01-31');
  await press(/^(?:Ask for the entries|Aktivität anfordern)$/u);
}
async function comeToFront(): Promise<void> {
  await act(() => {
    for (const listener of appStateListeners) listener('active');
  });
}

beforeEach(async () => {
  appStateListeners = [];
  jest.spyOn(AppState, 'addEventListener').mockImplementation((_type, listener) => {
    appStateListeners.push(listener);
    return {
      remove: () => {
        appStateListeners = appStateListeners.filter((each) => each !== listener);
      },
    };
  });
  AppState.currentState = 'active';
  mockAnnounce.mockClear();
  mockFocus.mockClear();
  mockSignIn.mockReset();
  await initializeI18n('en');
  await signIn('alice');
  serve([entry('FIRST', 0)]);
});
afterEach(async () => {
  await cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

it('says at the end of the feed that older entries are archived', async () => {
  await openPage();
  await fireEvent.press(await screen.findByRole('button', { name: 'More entries' }));
  expect(
    await screen.findByText('Older entries are archived. You can ask for them below.'),
  ).toBeOnTheScreen();
});

it('asks for whole days and shows the request as queued', async () => {
  await openPage();
  api.setUnlisted(ASK, { status: 202, body: request('queued') });
  listRequests(request('queued'));
  await ask();
  expect(await screen.findByText(PERIOD)).toBeOnTheScreen();
  expect(screen.getByText(/^The entries are being prepared/u)).toBeOnTheScreen();
  expect(api.sent(ASK).map(({ body }) => body)).toEqual([
    { from: startOf('2026-01-01'), to: startOf('2026-02-01') },
  ]);
});

it.each([
  ['', '2026-01-31', /^Enter a day that exists/u],
  ['2026-02-01', '2026-01-31', 'The last day must not be before the first day.'],
  ['2024-01-01', '2026-01-31', 'Choose 400 days at most.'],
])('refuses %s to %s', async (from, to, problem) => {
  await openPage();
  await fill(from, to);
  await press('Ask for the entries');
  expect(await screen.findByText(problem)).toBeOnTheScreen();
  expect(api.sent(ASK)).toEqual([]);
});

it('keeps the period over a new sign-in', async () => {
  await openPage();
  api.setUnlisted(ASK, refusal(403, 'recent_sign_in_required'));
  await ask();
  await screen.findByText(/last 15 minutes/u);
  mockSignIn.mockResolvedValueOnce({ status: 'cancelled' });
  await press('Sign in again');
  expect(await screen.findByText('The sign-in did not finish. Try again.')).toBeOnTheScreen();
  mockSignIn.mockResolvedValueOnce({ status: 'success' });
  await press('Sign in again');
  expect(await screen.findByText(/^You are signed in again/u)).toBeOnTheScreen();
  expect(mockSignIn).toHaveBeenLastCalledWith('dark', 'login', { freshLogin: true });
  expect(screen.getByLabelText('First day').props['value']).toBe('2026-01-01');
  expect(screen.getByLabelText('Last day').props['value']).toBe('2026-01-31');
});

it('takes a period that a sign-in brought back out of the address', async () => {
  await openPage('/settings/activity?from=2026-01-01&to=2026-01-31');
  expect(screen.getByLabelText('First day').props['value']).toBe('2026-01-01');
  expect(screen.getByLabelText('Last day').props['value']).toBe('2026-01-31');
  await waitFor(() => {
    expect(mockFocus.mock.lastCall?.[0].current?.props.children).toBe('Older entries');
  });
});

it('says from when a new request is possible and sends none before', async () => {
  await openPage();
  const wait = String((3 * DAY_MS) / 1000);
  api.setUnlisted(ASK, {
    ...refusal(429, 'activity_request_limit'),
    headers: { 'retry-after': wait },
  });
  await ask();
  const day = new Intl.DateTimeFormat('en', { dateStyle: 'long' }).format(Date.now() + 3 * DAY_MS);
  expect(await screen.findByText(new RegExp(`again from ${day}`, 'u'))).toBeOnTheScreen();
  await press('Ask for the entries');
  await press('Ask for the entries');
  expect(screen.getByText(new RegExp(`again from ${day}`, 'u'))).toBeOnTheScreen();
  expect(api.sent(ASK)).toHaveLength(1);
});

it('shows the request of another device when the server refuses a second one', async () => {
  await openPage();
  await waitFor(() => {
    expect(api.sent(LIST)).toHaveLength(1);
  });
  api.setUnlisted(ASK, refusal(409, 'activity_request_open'));
  listRequests(request('queued'));
  await ask();
  expect(await screen.findByText(/^You already have a request/u)).toBeOnTheScreen();
  expect(await screen.findByText(/^The entries are being prepared/u)).toBeOnTheScreen();
});

it('loads the list again when the app comes to the front and speaks the new state', async () => {
  listRequests(request('queued'));
  await openPage();
  await screen.findByText(/^The entries are being prepared/u);
  expect(mockAnnounce).not.toHaveBeenCalledWith(expect.stringMatching(/being prepared/u));
  listRequests(request('ready'));
  await comeToFront();
  expect(await screen.findByText(/^Ready until/u)).toBeOnTheScreen();
  expect(mockAnnounce).toHaveBeenCalledWith(expect.stringMatching(/^Ready until/u));
});

it.each([
  ['failed', /^The entries could not be prepared/u],
  ['expired', /^The result is deleted/u],
  ['paused', /^This version of the app does not know the state/u],
])('shows a request that is %s without a button', async (state, text) => {
  listRequests(request(state), request('ready', { id: 'request-2' }));
  await openPage();
  expect(await screen.findByText(text)).toBeOnTheScreen();
  expect(screen.getAllByRole('button', { name: /^Show the entries/u })).toHaveLength(1);
});

it('shows the pages of a result, also after a page without entries', async () => {
  listRequests(request('ready'));
  api.setUnlisted(RESULT, (query) => {
    switch (query.get('cursor')) {
      case null:
        return page([entry('OLD', 100)], 'empty');
      case 'empty':
        return page([], 'last');
      default:
        return page([entry('OLDER', 101)]);
    }
  });
  await openPage();
  await screen.findByText(/^Ready until/u);
  await press(`Show the entries: ${PERIOD}`);
  expect(await screen.findByTestId('activity-old')).toBeOnTheScreen();
  const [, moreOfResult] = screen.getAllByRole('button', { name: 'More entries' });
  if (moreOfResult === undefined) throw new Error('The result shows no button.');
  await fireEvent.press(moreOfResult);
  expect(await screen.findByTestId('activity-older')).toBeOnTheScreen();
  expect(screen.getByText('These are all entries of this period.')).toBeOnTheScreen();
  await press(/^Hide the entries/u);
  expect(screen.queryByTestId('activity-old')).toBeNull();
});

it('takes the entries away when the open result expires', async () => {
  listRequests(request('ready'));
  api.setUnlisted(RESULT, page([entry('OLD', 100)]));
  await openPage();
  await screen.findByText(/^Ready until/u);
  await press(/^Show the entries/u);
  await screen.findByTestId('activity-old');
  listRequests(request('expired'));
  await comeToFront();
  expect(await screen.findByText(/^The result is deleted/u)).toBeOnTheScreen();
  expect(screen.queryByTestId('activity-old')).toBeNull();
  expect(mockFocus.mock.lastCall?.[0].current?.props.children).toBe('Older entries');
});

it('says that a result is gone when the server no longer has it', async () => {
  listRequests(request('ready'));
  api.setUnlisted(RESULT, refusal(404, 'not_found'));
  await openPage();
  await screen.findByText(/^Ready until/u);
  await press(/^Show the entries/u);
  expect(await screen.findByText(/^This result is deleted/u)).toBeOnTheScreen();
});

it('shows a second account nothing of the first', async () => {
  listRequests(request('ready'));
  api.setUnlisted(RESULT, page([entry('ALICES', 100)]));
  await openPage();
  await fill('2026-01-01', '2026-01-31');
  await screen.findByText(/^Ready until/u);
  await press(/^Show the entries/u);
  await screen.findByTestId('activity-alices');
  serve([entry('BOBS', 0)]);
  await signIn('bob');
  await act(() => {
    router.setParams({ account: 'bob' });
  });
  expect(await screen.findByTestId('activity-bobs')).toBeOnTheScreen();
  expect(screen.queryByTestId('activity-alices')).toBeNull();
  expect(screen.queryByText(PERIOD)).toBeNull();
  expect(screen.getByLabelText('First day').props['value']).not.toBe('2026-01-01');
});

it('translates the archive', async () => {
  listRequests(
    request('ready'),
    ...['queued', 'failed', 'expired', 'paused'].map((state) => request(state, { id: state })),
  );
  api.setUnlisted(RESULT, page([entry('OLD', 100)]));
  api.setUnlisted(ASK, refusal(403, 'recent_sign_in_required'));
  const show = async () => {
    const view = await openPage();
    await screen.findByText(/^(?:Ready until|Bereit bis)/u);
    await press(/^(?:Show the entries|Ergebnis anzeigen)/u);
    await screen.findByTestId('activity-old');
    await ask();
    await screen.findByRole('button', { name: /^(?:Sign in again|Neu anmelden)$/u });
    return view;
  };
  expect(await untranslated(show, ['Filter'])).toEqual([]);
});
