import { AppState, Platform, Text, type AppStateStatus } from 'react-native';
import { act, cleanup, fireEvent, screen, waitFor, within } from '@testing-library/react-native';
import { router, Stack } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import PermissionsRoute from '../../app/settings/permissions';
import { initializeI18n } from '../localization/i18n';
import {
  AGENT,
  FakeApi,
  refusal,
  REVOKED_AGENT,
  SECRET,
  TOKEN,
  unreadable,
} from '../test/permissions-api';
import { untranslated } from '../test/untranslated';

const mockFetch = jest.fn<unknown, unknown[]>();
let mockSubject = 'alice';
jest.mock('../api', () => ({
  apiFetch: Object.assign((...request: unknown[]) => mockFetch(...request), { accountBound: true }),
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

import { setStringAsync } from 'expo-clipboard';
import { confirmApiSession } from '../api-session';

const PATH = '/settings/permissions';
const NAMES = [
  AGENT.clientId,
  `Client ID: ${AGENT.clientId}`,
  'old reports: read',
  '• old reports: read',
  SECRET,
];

let api: FakeApi;

function serve(next: FakeApi): void {
  api = next;
  mockFetch.mockImplementation((...request) =>
    next.fetch(...(request as Parameters<FakeApi['fetch']>)),
  );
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
  'settings/permissions': PermissionsRoute,
};

async function showPage(initialUrl = PATH) {
  const page = renderRouter(app, { initialUrl });
  await page;
  return page;
}

async function openPage() {
  const page = await showPage();
  await screen.findByRole('button', { name: 'New token' });
  await screen.findByRole('header', { name: AGENT.label });
  await screen.findByRole('header', { name: TOKEN.name });
  return page;
}

const press = async (name: string): Promise<void> => {
  await fireEvent.press(screen.getByRole('button', { name }));
};
const dialog = () => within(screen.getByTestId('dialog'));
const pressIn = async (name: string): Promise<void> => {
  await fireEvent.press(dialog().getByRole('button', { name }));
};
const box = (name: string) => dialog().getByRole('checkbox', { name });
const entry = (id: string) => within(screen.getByTestId(`credential-${id}`));

async function openDialog(button: string): Promise<void> {
  await press(button);
  await fireEvent(screen.getByTestId('dialog'), 'show');
}

async function createToken(): Promise<void> {
  await openDialog('New token');
  await fireEvent.changeText(dialog().getByLabelText('Token name'), TOKEN.name);
  await pressIn('Create token');
  await screen.findByText(SECRET);
}

beforeEach(async () => {
  await initializeI18n('en');
  await signIn('alice');
  serve(new FakeApi());
  jest.mocked(setStringAsync).mockResolvedValue(true);
});
afterEach(async () => {
  await cleanup();
  jest.restoreAllMocks();
});

it('shows what each assistant and token may do and until when', async () => {
  await openPage();
  const helper = entry(AGENT.id);
  expect(helper.getByText('• See your items')).toBeOnTheScreen();
  expect(helper.getByText('• old reports: read')).toBeOnTheScreen();
  expect(helper.getByText(`Client ID: ${AGENT.clientId}`)).toBeOnTheScreen();
  expect(helper.getByText(/^Active until /u)).toBeOnTheScreen();
  expect(entry(REVOKED_AGENT.id).getByText(/^Revoked on /u)).toBeOnTheScreen();
  expect(entry(TOKEN.id).getByText(`Starts with ${TOKEN.displayPrefix}`)).toBeOnTheScreen();
});

it('says that there are no assistants and no tokens', async () => {
  api.set('GET /agent-grants', { status: 200, body: [] });
  api.set('GET /api-tokens', { status: 200, body: [] });
  await showPage();
  expect(await screen.findByText('No assistant is connected.')).toBeOnTheScreen();
  expect(await screen.findByText('You have no API tokens.')).toBeOnTheScreen();
});

it('creates a token with the default permissions and shows its secret until it is hidden', async () => {
  await openPage();
  await createToken();
  expect(api.sent('POST /api-tokens').map(({ body }) => body)).toEqual([
    { name: TOKEN.name, permissions: ['items:read'], expiresInDays: 90 },
  ]);
  expect(screen.queryByTestId('dialog')).toBeNull();
  expect(setStringAsync).not.toHaveBeenCalled();
  await press('Hide token');
  expect(screen.queryByText(SECRET)).toBeNull();
});

it('forgets the secret when another page opens', async () => {
  await openPage();
  await createToken();
  await act(() => {
    router.push('/');
  });
  expect(screen.queryByText(SECRET, { includeHiddenElements: true })).toBeNull();
  await act(() => {
    router.back();
  });
  expect(await screen.findByRole('button', { name: 'New token' })).toBeOnTheScreen();
  expect(screen.queryByText(SECRET)).toBeNull();
});

it('drops a secret that arrives after the person left the page', async () => {
  await openPage();
  const release = api.hold('POST /api-tokens');
  await openDialog('New token');
  await fireEvent.changeText(dialog().getByLabelText('Token name'), TOKEN.name);
  await pressIn('Create token');
  await act(() => {
    router.push('/');
  });
  await act(async () => {
    release();
    await Promise.resolve();
  });
  await waitFor(() => {
    expect(api.sent('GET /api-tokens')).toHaveLength(2);
  });
  expect(screen.queryByText(SECRET, { includeHiddenElements: true })).toBeNull();
});

it('covers the secret while the app is not in front', async () => {
  const listeners = new Set<(state: AppStateStatus) => void>();
  jest.spyOn(AppState, 'addEventListener').mockImplementation((_event, listener) => {
    listeners.add(listener);
    return { remove: () => listeners.delete(listener) };
  });
  const change = async (state: AppStateStatus): Promise<void> => {
    await act(() => {
      AppState.currentState = state;
      for (const listener of listeners) listener(state);
    });
  };
  await openPage();
  await createToken();
  await change('inactive');
  expect(screen.queryByText(SECRET)).toBeNull();
  await change('active');
  expect(screen.getByText(SECRET)).toBeOnTheScreen();
});

it.each([
  ['works', () => Promise.resolve(true), 'The token is copied.'],
  [
    'is refused',
    () => Promise.resolve(false),
    'Copying did not work. Select the token and copy it.',
  ],
  [
    'fails',
    () => Promise.reject(new Error('denied')),
    'Copying did not work. Select the token and copy it.',
  ],
])('says when copying the token %s', async (_when, copy, text) => {
  jest.mocked(setStringAsync).mockImplementation(copy);
  await openPage();
  await createToken();
  await press('Copy token');
  expect(await screen.findByText(text)).toBeOnTheScreen();
  expect(setStringAsync).toHaveBeenCalledWith(SECRET);
  expect(screen.getByText(SECRET)).toHaveProp('selectable', true);
});

it('keeps the token form open and names what is missing', async () => {
  await openPage();
  await openDialog('New token');
  await fireEvent.press(box('See your items'));
  await pressIn('Create token');
  expect(dialog().getByText('Choose at least one permission.')).toBeOnTheScreen();
  expect(dialog().getByLabelText('Token name')).toHaveProp(
    'accessibilityHint',
    expect.stringMatching(/name/u),
  );
  expect(api.sent('POST /api-tokens')).toEqual([]);
  await fireEvent.press(box('See your items'));
  expect(dialog().queryByText('Choose at least one permission.')).toBeNull();
});

it('keeps the form and the reason when the server refuses a token', async () => {
  api.set('POST /api-tokens', refusal(409, 'api_token_limit_reached', { limit: 20 }));
  await openPage();
  await openDialog('New token');
  await fireEvent.changeText(dialog().getByLabelText('Token name'), 'NEW');
  await pressIn('Create token');
  expect(await dialog().findByText(/Revoke one first/u)).toBeOnTheScreen();
  expect(dialog().getByLabelText('Token name')).toHaveDisplayValue('NEW');
  expect(screen.queryByText(/server detail/u)).toBeNull();
});

it('says that a token may exist when its answer is unreadable', async () => {
  api.set('POST /api-tokens', unreadable(201, { id: 'token-1' }));
  await openPage();
  await openDialog('New token');
  await fireEvent.changeText(dialog().getByLabelText('Token name'), 'NEW');
  await pressIn('Create token');
  expect(await dialog().findByText(/The token may exist/u)).toBeOnTheScreen();
  await waitFor(() => {
    expect(api.sent('GET /api-tokens')).toHaveLength(2);
  });
});

it('sends the chosen lifetime', async () => {
  await openPage();
  await openDialog('New token');
  await fireEvent.changeText(dialog().getByLabelText('Token name'), 'NEW');
  await fireEvent.press(dialog().getByRole('radio', { name: '7 days from now' }));
  expect(dialog().getByRole('radio', { name: '7 days from now' })).toBeChecked();
  await pressIn('Create token');
  await screen.findByText(SECRET);
  expect(api.sent('POST /api-tokens')[0]?.body).toMatchObject({ expiresInDays: 7 });
});

it('warns about a risky permission and ticks read with write', async () => {
  await openPage();
  await openDialog('New token');
  await fireEvent.press(box('See your items'));
  await fireEvent.press(box('Create and change items'));
  expect(box('See your items')).toBeChecked();
  expect(dialog().queryByText(/hard to undo/u)).toBeNull();
  await fireEvent.press(box('Delete items'));
  expect(dialog().getByText(/hard to undo.*Delete items/u)).toBeOnTheScreen();
});

it('ticks a permission with Space in a browser, once for a key that is held down', async () => {
  await openPage();
  jest.replaceProperty(Platform, 'OS', 'web');
  await openDialog('New token');
  const preventDefault = jest.fn();
  const name = 'Create and change items';
  const space = async (repeat: boolean) =>
    fireEvent(box(name), 'keyDown', { key: ' ', repeat, preventDefault });
  expect(box(name)).not.toBeChecked();
  await space(false);
  expect(box(name)).toBeChecked();
  await space(true);
  expect(box(name)).toBeChecked();
  expect(preventDefault).toHaveBeenCalledTimes(2);
  await space(false);
  expect(box(name)).not.toBeChecked();
});

it('removes a permission the app no longer offers and sends the other values unchanged', async () => {
  await openPage();
  await openDialog(`Change: ${AGENT.label}`);
  expect(dialog().getByRole('header', { name: 'No longer offered' })).toBeOnTheScreen();
  await fireEvent.press(box('old reports: read'));
  await pressIn('Save');
  expect(await screen.findByText(`The permissions of ${AGENT.label} are saved.`)).toBeOnTheScreen();
  expect(api.sent('PATCH /agent-grants/grant-1').map(({ body }) => body)).toEqual([
    { label: AGENT.label, permissions: ['items:read'], expiresAt: AGENT.expiresAt },
  ]);
  await waitFor(() => {
    expect(api.sent('GET /agent-grants')).toHaveLength(2);
  });
});

it('sends nothing when the form is saved without a change', async () => {
  await openPage();
  await openDialog(`Change: ${AGENT.label}`);
  await pressIn('Save');
  expect(screen.queryByTestId('dialog')).toBeNull();
  expect(api.sent('PATCH /agent-grants/grant-1')).toEqual([]);
});

it.each([
  [
    `Revoke: ${AGENT.label}`,
    'Revoke',
    'DELETE /agent-grants/grant-1',
    `${AGENT.label} no longer has access.`,
  ],
  [
    `Reconnect: ${REVOKED_AGENT.label}`,
    'Reconnect',
    'POST /agent-grants/grant-2/reconnect',
    `${REVOKED_AGENT.label} is connected again with the default permissions.`,
  ],
  [
    `Revoke: ${TOKEN.name}`,
    'Revoke',
    'DELETE /api-tokens/token-1',
    `The token ${TOKEN.name} no longer works.`,
  ],
])('asks before %s and reports the result', async (button, confirm, call, result) => {
  await openPage();
  await openDialog(button);
  await pressIn('Cancel');
  expect(api.sent(call)).toEqual([]);
  await openDialog(button);
  await pressIn(confirm);
  expect(await screen.findByText(result)).toBeOnTheScreen();
  expect(api.sent(call)).toHaveLength(1);
});

it('hides a new token when it is revoked', async () => {
  await openPage();
  await createToken();
  await openDialog(`Revoke: ${TOKEN.name}`);
  await pressIn('Revoke');
  expect(await screen.findByText(`The token ${TOKEN.name} no longer works.`)).toBeOnTheScreen();
  expect(screen.queryByText(SECRET)).toBeNull();
});

it('closes a dialog with the Back button of the phone', async () => {
  await openPage();
  await openDialog(`Revoke: ${AGENT.label}`);
  await fireEvent(screen.getByTestId('dialog'), 'requestClose');
  expect(screen.queryByTestId('dialog')).toBeNull();
  expect(api.sent('DELETE /agent-grants/grant-1')).toEqual([]);
});

it('sends one request for two presses and shows a late failure after the dialog closed', async () => {
  api.set('DELETE /agent-grants/grant-1', refusal(500, 'internal'));
  const release = api.hold('DELETE /agent-grants/grant-1');
  await openPage();
  await openDialog(`Revoke: ${AGENT.label}`);
  await pressIn('Revoke');
  await pressIn('Revoke');
  await pressIn('Cancel');
  await act(async () => {
    release();
    await Promise.resolve();
  });
  expect(await screen.findByText(/That did not work/u)).toBeOnTheScreen();
  expect(api.sent('DELETE /agent-grants/grant-1')).toHaveLength(1);
});

it.each([
  ['GET /permissions', 'Could not load the list of permissions.'],
  ['GET /agent-grants', 'Could not load your assistants.'],
  ['GET /api-tokens', 'Could not load your API tokens.'],
] as const)('offers a retry when %s fails and keeps the rest', async (call, text) => {
  api.set(call, refusal(500, 'internal'));
  await showPage();
  expect(await screen.findByText(text)).toBeOnTheScreen();
  serve(new FakeApi());
  await press('Try again');
  await waitFor(() => {
    expect(screen.queryByText(text)).toBeNull();
  });
  expect(await screen.findByRole('button', { name: 'New token' })).toBeOnTheScreen();
  expect(await screen.findByRole('header', { name: AGENT.label })).toBeOnTheScreen();
  expect(await screen.findByRole('header', { name: TOKEN.name })).toBeOnTheScreen();
});

it('drops the lists, the secret and late answers of the account before', async () => {
  const page = await openPage();
  await createToken();
  const alice = api;
  const release = alice.hold('GET /agent-grants');
  await openDialog(`Revoke: ${AGENT.label}`);
  await pressIn('Revoke');
  await waitFor(() => {
    expect(alice.sent('GET /agent-grants')).toHaveLength(2);
  });

  const bob = new FakeApi();
  bob.set('GET /agent-grants', { status: 200, body: [{ ...AGENT, label: 'BOBS HELPER' }] });
  serve(bob);
  await signIn('bob');
  await act(() => {
    router.setParams({ account: 'bob' });
  });
  expect(screen.queryByText(SECRET)).toBeNull();
  await screen.findByRole('header', { name: 'BOBS HELPER' });
  await act(async () => {
    release();
    await Promise.resolve();
  });
  expect(screen.queryByRole('header', { name: AGENT.label })).toBeNull();
  await page.unmount();
});

it('loads nothing before the server confirmed the account', async () => {
  mockSubject = 'carol';
  await showPage();
  expect(screen.getByRole('header', { name: 'Assistants and API tokens' })).toBeOnTheScreen();
  expect(api.requests).toEqual([]);
  await signIn('carol');
  expect(await screen.findByRole('header', { name: AGENT.label })).toBeOnTheScreen();
});

it('leads to the settings when a link opened the page', async () => {
  await openPage();
  await press('App settings');
  expect(await screen.findByText('SETTINGS')).toBeOnTheScreen();
});

async function openTranslatedDialog(testId: string, index: number) {
  const page = await showPage();
  const row = within(await screen.findByTestId(testId));
  await waitFor(() => {
    expect(row.getAllByRole('button').length).toBeGreaterThan(index);
  });
  await fireEvent.press(row.getAllByRole('button')[index] ?? row.getByRole('header'));
  await screen.findByTestId('dialog');
  return page;
}

it.each([
  ['the change', `credential-${AGENT.id}`, 0],
  ['the end of an access', `credential-${AGENT.id}`, 1],
  ['a new connection', `credential-${REVOKED_AGENT.id}`, 0],
  ['the end of a token', `credential-${TOKEN.id}`, 0],
])('translates the page with the dialog for %s', async (_dialog, testId, index) => {
  expect(await untranslated(() => openTranslatedDialog(testId, index), NAMES)).toEqual([]);
});

it('translates the failures of the page', async () => {
  for (const call of ['GET /permissions', 'GET /agent-grants', 'GET /api-tokens'] as const) {
    api.set(call, refusal(500, 'internal'));
  }
  const showFailures = async () => {
    const page = await showPage();
    await waitFor(() => {
      expect(screen.getAllByRole('button', { name: /^(?:Try again|Erneut)/u })).toHaveLength(3);
    });
    return page;
  };
  expect(await untranslated(showFailures, NAMES)).toEqual([]);
});
