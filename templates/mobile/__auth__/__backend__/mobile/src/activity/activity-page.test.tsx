import type { RefObject } from 'react';
import { Text } from 'react-native';
import { act, cleanup, fireEvent, screen, waitFor } from '@testing-library/react-native';
import { NetworkError } from '@baukit/api-runtime';
import type { ActivityEntry } from '@baukit/api-runtime/activity';
import { router, Stack } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import ActivityRoute from '../../app/settings/activity';
import { initializeI18n } from '../localization/i18n';
import { activityAnswer } from '../test/activity-api';
import { AGENT, FakeApi, refusal, REVOKED_AGENT, TOKEN } from '../test/permissions-api';
import { untranslated } from '../test/untranslated';

const mockFetch = jest.fn<unknown, unknown[]>();
let mockSubject = 'alice';
jest.mock('../api', () => ({
  apiFetch: Object.assign((...request: unknown[]) => mockFetch(...request), { accountBound: true }),
}));
const mockFocus = jest.fn<undefined, [RefObject<{ props: { children?: unknown } } | null>]>();
jest.mock('@baukit/a11y-core', () => ({
  ...jest.requireActual<typeof import('@baukit/a11y-core')>('@baukit/a11y-core'),
  focusAccessibilityElement: (target: Parameters<typeof mockFocus>[0]) => {
    mockFocus(target);
  },
}));
jest.mock('../auth', () => ({
  authClient: { session: () => ({ accessToken: mockSubject }) },
  useAuth: () => ({ subject: mockSubject }),
}));
jest.mock('../theme', () => {
  const theme = jest.requireActual<typeof import('../theme')>('../theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});
jest.mock('expo-clipboard', () => ({ setStringAsync: jest.fn() }));

import { confirmApiSession } from '../api-session';

const PATH = '/settings/activity';
const FEED = 'GET /me/activity';
const HOUR_MS = 3_600_000;
const DAY_MS = 24 * HOUR_MS;
const NOON = new Date().setHours(12, 0, 0, 0);

const entry = (id: string, age: number, change: Partial<ActivityEntry> = {}): ActivityEntry => ({
  id,
  occurredAt: new Date(NOON - age).toISOString(),
  action: 'item.created',
  outcome: 'succeeded',
  actor: { kind: 'self' },
  via: { kind: 'session' },
  target: { kind: 'item', id: 'item-1', label: 'SHOPPING' },
  count: 1,
  ...change,
});
const byToken = { kind: 'api_token', id: TOKEN.id, label: TOKEN.name, active: true };
const byAgent = { kind: 'oauth_client', id: AGENT.id, label: AGENT.label, active: true };

const ENTRIES = [
  entry('mine', 0),
  entry('token', HOUR_MS, {
    action: 'item.deleted',
    target: { kind: 'item' },
    via: byToken,
    count: 3,
  }),
  entry('agent', DAY_MS, { action: 'item.updated', via: byAgent, outcome: 'denied' }),
  entry('support', 3 * DAY_MS, { action: 'data.opened', actor: { kind: 'support' } }),
  entry('old', 200 * DAY_MS, { action: 'account.login' }),
].map(({ target, via, ...each }) => ({
  ...each,
  ...(each.action.startsWith('item') ? { target } : {}),
  ...(each.actor.kind === 'self' ? { via } : {}),
})) as readonly ActivityEntry[];

let api: FakeApi;

function serve(next: FakeApi): void {
  api = next;
  mockFetch.mockImplementation((...request) =>
    next.fetch(...(request as Parameters<FakeApi['fetch']>)),
  );
}

function serveEntries(entries: readonly ActivityEntry[], pageSize?: number): void {
  const next = new FakeApi();
  next.set(FEED, activityAnswer(entries, pageSize));
  serve(next);
}

async function signIn(subject: string): Promise<void> {
  await act(() => {
    mockSubject = subject;
    confirmApiSession({ accessToken: subject, profileId: subject });
  });
}

const app = {
  _layout: () => <Stack />,
  index: () => null,
  settings: () => <Text>SETTINGS</Text>,
  'settings/activity': ActivityRoute,
};

async function showPage() {
  const page = renderRouter(app, { initialUrl: PATH });
  await page;
  return page;
}

async function openPage() {
  const page = await showPage();
  await screen.findByTestId('activity-mine');
  await fireEvent.press(
    screen.getByRole('button', { name: /^(?:Show filters|Filter anzeigen)$/u }),
  );
  await screen.findByRole('radio', { name: TOKEN.name });
  return page;
}

const shown = (): string[] =>
  screen
    .queryAllByTestId(/^activity-/u)
    .map(({ props }) => String(props['testID']).replace('activity-', ''));
const showsOnly = async (...ids: readonly string[]): Promise<void> => {
  await waitFor(() => {
    expect(shown()).toEqual(ids);
  });
};
const press = async (name: string): Promise<void> => {
  await fireEvent.press(screen.getByRole('button', { name }));
};
const choose = async (name: string): Promise<void> => {
  await fireEvent.press(screen.getByRole('radio', { name }));
};
const type = async (text: string): Promise<void> => {
  await fireEvent.changeText(screen.getByLabelText(/^(?:Search|Suche)$/u), text);
};
const row = (id: string) => screen.getByTestId(`activity-${id}`);
const lastQuery = (): string => api.sent(FEED).at(-1)?.query.toString() ?? '';

beforeEach(async () => {
  await initializeI18n('en');
  await signIn('alice');
  serveEntries(ENTRIES);
});
afterEach(async () => {
  await cleanup();
  jest.restoreAllMocks();
});

it('says what the person answered to an agent that asked first', async () => {
  const answered = (answer: 'approved' | 'rejected') => ({
    decision: { answer, pendingActionId: 'action-1' },
  });
  serveEntries([
    entry('yes', 0, answered('approved')),
    entry('no', 0, { ...answered('rejected'), outcome: 'denied' }),
  ]);
  await showPage();
  await screen.findByTestId('activity-yes');
  expect(row('yes')).toHaveTextContent(/approved by you/u);
  expect(row('no')).toHaveTextContent(/rejected by you/u);
  expect(row('no')).not.toHaveTextContent(/refused/u);
});

it('tells in one sentence what happened, when and by whom, newest first', async () => {
  await openPage();
  expect(shown()).toEqual(['mine', 'token', 'agent', 'support']);
  expect(row('mine')).toHaveTextContent('Item created, "SHOPPING". At 12:00 PM by you.');
  expect(row('token')).toHaveTextContent(
    `Item deleted, 3 times. At 11:00 AM by you with the API token ${TOKEN.name}.`,
  );
  expect(row('agent')).toHaveTextContent(
    `Item changed, "SHOPPING", refused. At 12:00 PM by the assistant ${AGENT.label}.`,
  );
  expect(row('support')).toHaveTextContent('Account data opened. At 12:00 PM by Support.');
});

it('puts the entries under their days', async () => {
  await openPage();
  expect(screen.getByRole('header', { name: 'Today' })).toBeOnTheScreen();
  expect(screen.getByRole('header', { name: 'Yesterday' })).toBeOnTheScreen();
  expect(screen.getByRole('header', { name: /^\w+day, .+ \d{4}$/u })).toBeOnTheScreen();
});

it.each([
  ['a deleted token', { via: { kind: 'api_token', id: 'gone' } }, 'by a deleted token.'],
  ['a deleted assistant', { via: { kind: 'oauth_client', id: 'gone' } }, 'by a deleted assistant.'],
  ['an unknown credential', { via: { kind: 'telepathy' } }, 'by you in another way.'],
  ['an unknown actor', { actor: { kind: 'robot' } }, 'by an unknown source.'],
  ['a member', { actor: { kind: 'member', label: 'ROBIN' } }, 'by ROBIN.'],
  ['support staff with a name', { actor: { kind: 'support', label: 'ROBIN' } }, 'by Support.'],
  ['an unknown action', { action: 'moon.landed', target: { kind: 'moon' } }, 'Other action. At'],
])('has words for %s', async (_what, change, text) => {
  serveEntries([entry('odd', 0, change)]);
  await showPage();
  expect(await screen.findByTestId('activity-odd')).toHaveTextContent(text, { exact: false });
});

it('loads older entries on demand and says where the list ends', async () => {
  serveEntries(ENTRIES, 2);
  await openPage();
  expect(shown()).toEqual(['mine', 'token']);
  await press('More entries');
  await showsOnly('mine', 'token', 'agent', 'support');
  expect(screen.queryByText(/400 days/u)).toBeNull();
  await press('More entries');
  await showsOnly('mine', 'token', 'agent', 'support', 'old');
  await press('More entries');
  expect(
    await screen.findByText('That is everything. Entries are kept for 400 days.'),
  ).toBeOnTheScreen();
  expect(screen.queryByRole('button', { name: 'More entries' })).toBeNull();
});

it('moves the focus to the end of the list when there are no older entries', async () => {
  serveEntries([entry('mine', 0)]);
  await openPage();
  mockFocus.mockClear();
  await press('More entries');
  const end = 'That is everything. Entries are kept for 400 days.';
  expect(await screen.findByText(end)).toBeOnTheScreen();
  expect(mockFocus.mock.calls.map(([target]) => target.current?.props.children)).toEqual([end]);
});

it('keeps what it shows when older entries fail, and tries again', async () => {
  await openPage();
  api.set(FEED, refusal(503, 'unavailable'));
  await press('More entries');
  expect(await screen.findByText(/The service is unavailable/u)).toBeOnTheScreen();
  expect(shown()).toHaveLength(4);
  api.set(FEED, activityAnswer(ENTRIES));
  await press('Try again');
  await showsOnly('mine', 'token', 'agent', 'support', 'old');
});

it('says when the server does not answer, and tries again', async () => {
  mockFetch.mockImplementation(() =>
    Promise.reject(new NetworkError('server detail', 'req-1', undefined)),
  );
  await showPage();
  expect(await screen.findByText(/^The server did not answer/u)).toBeOnTheScreen();
  expect(screen.queryByText(/server detail/u)).toBeNull();
  serveEntries(ENTRIES);
  for (const button of screen.getAllByRole('button', { name: 'Try again' })) {
    await fireEvent.press(button);
  }
  await showsOnly('mine', 'token', 'agent', 'support');
});

it('tells a new account that changes will appear', async () => {
  serveEntries([]);
  await showPage();
  expect(
    await screen.findByText('Nothing here yet. Changes appear here from now on.'),
  ).toBeOnTheScreen();
  expect(screen.queryByRole('button', { name: 'Reset filters' })).toBeNull();
});

it('filters by period, kind and who did it, and resets the filters', async () => {
  await openPage();
  await choose('7 days');
  await showsOnly('mine', 'token', 'agent', 'support');
  await choose('Items');
  await showsOnly('mine', 'token', 'agent');
  await choose('Me directly');
  await showsOnly('mine');
  expect(lastQuery()).toContain('via=session');
  await choose(TOKEN.name);
  await showsOnly('token');
  await choose(`${REVOKED_AGENT.label} (no longer active)`);
  expect(await screen.findByText('No entries for these filters')).toBeOnTheScreen();
  await press('Reset filters');
  await showsOnly('mine', 'token', 'agent', 'support');
  expect(screen.getByRole('radio', { name: 'Everything' })).toBeChecked();
  expect(screen.getByRole('radio', { name: 'Anyone' })).toBeChecked();
});

it.each([
  ['en', 'deleted', 'Kind of action: Item deleted'],
  ['de', 'gelöscht', 'Art der Aktion: Eintrag gelöscht'],
] as const)('finds the same entries in %s for "%s"', async (language, text, match) => {
  await initializeI18n(language);
  await openPage();
  await type(text);
  await showsOnly('token');
  expect(screen.getByText(match)).toBeOnTheScreen();
  expect(lastQuery()).toContain('action=item.deleted');
});

it('finds an assistant by its name and sends only its id', async () => {
  await openPage();
  await type(AGENT.label.toLowerCase());
  await showsOnly('agent');
  expect(screen.getByText(`Done by: ${AGENT.label}`)).toBeOnTheScreen();
  expect(lastQuery()).toContain(`viaId=${AGENT.id}`);
  const sent = api.requests.map(({ query }) => query.toString().toLowerCase());
  expect(sent.filter((query) => query.includes(AGENT.label.toLowerCase()))).toEqual([]);
});

it('asks to choose when several names match', async () => {
  serveEntries(ENTRIES);
  api.set('GET /agent-grants', {
    status: 200,
    body: [AGENT, { ...AGENT, id: 'grant-9', label: 'HELPER TWO' }],
  });
  await openPage();
  await press('Hide filters');
  await type('helper');
  expect(await screen.findByText(/^Several names match: HELPER, HELPER TWO\./u)).toBeOnTheScreen();
  expect(shown()).toEqual([]);
  await choose('HELPER TWO');
  expect(await screen.findByText('Done by: HELPER TWO')).toBeOnTheScreen();
  expect(screen.getByRole('radio', { name: 'HELPER TWO' })).toBeChecked();
});

it('asks the server nothing when no kind and no name matches', async () => {
  await openPage();
  const before = api.sent(FEED).length;
  await type('shopping list');
  expect(await screen.findByText('No entries for these filters')).toBeOnTheScreen();
  expect(api.sent(FEED)).toHaveLength(before);
  expect(screen.getByText(/It does not search titles/u)).toBeOnTheScreen();
});

it('says how many filters are active while they are hidden', async () => {
  await openPage();
  await choose('Items');
  await choose('Me directly');
  await press('Hide filters');
  expect(screen.queryByRole('radio')).toBeNull();
  await press('Show filters, 2 active');
  expect(screen.getByRole('radio', { name: 'Items' })).toBeChecked();
});

it('still shows the entries when the names of tokens do not load', async () => {
  api.set('GET /api-tokens', refusal(500, 'internal'));
  await showPage();
  await showsOnly('mine', 'token', 'agent', 'support');
  expect(await screen.findByText(/^Could not load the names/u)).toBeOnTheScreen();
  api.set('GET /api-tokens', { status: 200, body: [TOKEN] });
  await press('Try again');
  await press('Show filters');
  expect(await screen.findByRole('radio', { name: TOKEN.name })).toBeOnTheScreen();
});

it('drops the entries, the filters and late answers of the account before', async () => {
  await openPage();
  await choose('Items');
  await showsOnly('mine', 'token', 'agent');
  const release = api.hold(FEED);
  await choose('All');
  await waitFor(() => {
    expect(api.sent(FEED).length).toBeGreaterThan(2);
  });

  serveEntries([entry('bobs', 0)]);
  await signIn('bob');
  await act(() => {
    router.setParams({ account: 'bob' });
  });
  await showsOnly('bobs');
  await act(async () => {
    release();
    await Promise.resolve();
  });
  expect(shown()).toEqual(['bobs']);
  await press('Show filters');
  expect(screen.getByRole('radio', { name: 'All' })).toBeChecked();
});

it('loads nothing before the server confirmed the account', async () => {
  mockSubject = 'carol';
  await showPage();
  expect(screen.getByRole('header', { name: 'Activity' })).toBeOnTheScreen();
  expect(api.requests).toEqual([]);
  await signIn('carol');
  await showsOnly('mine', 'token', 'agent', 'support');
});

it('leads to the settings when a link opened the page', async () => {
  await openPage();
  await press('App settings');
  expect(await screen.findByText('SETTINGS')).toBeOnTheScreen();
});

it('translates the page with entries, without entries and after a failure', async () => {
  const names = ['Filter'];
  expect(await untranslated(openPage, names)).toEqual([]);

  serveEntries([]);
  const showEmpty = async () => {
    const page = await showPage();
    await screen.findByText(/^(?:Nothing here yet|Hier ist noch nichts)/u);
    return page;
  };
  expect(await untranslated(showEmpty, names)).toEqual([]);

  api.set(FEED, refusal(500, 'internal'));
  const showFailure = async () => {
    const page = await showPage();
    await screen.findByRole('button', { name: /^(?:Try again|Erneut)/u });
    return page;
  };
  expect(await untranslated(showFailure, names)).toEqual([]);
});
