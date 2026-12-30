import { act, cleanup, fireEvent, screen, waitFor, within } from '@testing-library/react-native';
import { Stack } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import PermissionsRoute from '../../app/settings/permissions';
import { initializeI18n } from '../localization/i18n';
import { AGENT, FakeApi, PERMISSIONS, refusal, SECRET, TOKEN } from '../test/permissions-api';
import { untranslated } from '../test/untranslated';

const mockFetch = jest.fn<unknown, unknown[]>();
jest.mock('../api', () => ({
  apiFetch: Object.assign((...request: unknown[]) => mockFetch(...request), { accountBound: true }),
}));
jest.mock('../auth', () => ({
  authClient: { session: () => ({ accessToken: 'alice' }) },
  useAuth: () => ({ subject: 'alice' }),
}));
jest.mock('../theme', () => {
  const theme = jest.requireActual<typeof import('../theme')>('../theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

import { confirmApiSession } from '../api-session';

const CREATE = 'POST /api-tokens';
const PATCH = 'PATCH /agent-grants/grant-1';
const SELECTABLE = 'GET /selectable/item';
const CHANGE = `Change: ${AGENT.label}`;
const NEEDED = 'Choose at least one item, or select "All items".';
const REFUSED = /^The server did not accept this choice/u;
const TEA = { id: 'a', name: 'TEA' };
const MILK = { id: 'b', name: 'MILK' };
const COCOA = { id: 'c', name: 'COCOA' };

/** Answers like the API: names for `ids`, the matches of a search, else two pages. */
function selectable(query: URLSearchParams) {
  const all = [TEA, MILK, COCOA];
  const ids = query.get('ids')?.split(',');
  const search = query.get('search');
  const page = (items: readonly (typeof TEA)[], nextCursor: string | null = null) => ({
    status: 200 as const,
    body: { items, nextCursor },
  });
  if (ids !== undefined) return page(all.filter(({ id }) => ids.includes(id)));
  if (search !== null) return page(all.filter(({ name }) => name.includes(search)));
  return query.has('cursor') ? page([COCOA]) : page([TEA, MILK], 'next');
}

const app = {
  _layout: () => <Stack />,
  index: () => null,
  'settings/permissions': PermissionsRoute,
};
let api: FakeApi;

beforeEach(async () => {
  await initializeI18n('en');
  await act(() => {
    confirmApiSession({ accessToken: 'alice', profileId: 'alice' });
  });
  api = new FakeApi();
  const permissions = PERMISSIONS.map((permission) => ({ ...permission, within: 'item' }));
  api.set('GET /permissions', { status: 200, body: { version: 1, permissions } });
  api.set(SELECTABLE, selectable);
  mockFetch.mockImplementation((...request) =>
    api.fetch(...(request as Parameters<FakeApi['fetch']>)),
  );
});
afterEach(cleanup);

const limitAgent = (...item: string[]): void => {
  const agent = { ...AGENT, permissions: ['items:read'], resources: { item } };
  api.set('GET /agent-grants', { status: 200, body: [agent] });
};

async function showPage() {
  const page = renderRouter(app, { initialUrl: '/settings/permissions' });
  await page;
  await screen.findByTestId(`credential-${AGENT.id}`);
  await screen.findByTestId(`credential-${TOKEN.id}`);
  return page;
}

const dialog = () => within(screen.getByTestId('dialog'));
const type = async (label: string, text: string): Promise<void> => {
  await fireEvent.changeText(dialog().getByLabelText(label), text);
};
const pressIn = async (name: string): Promise<void> => {
  await fireEvent.press(dialog().getByRole('button', { name }));
};
async function openForm(button: string): Promise<void> {
  await showPage();
  await fireEvent.press(await screen.findByRole('button', { name: button }));
  await fireEvent(screen.getByTestId('dialog'), 'show');
}

const pick = async (name: string): Promise<void> => {
  await fireEvent.press(dialog().getByRole('radio', { name }));
};
const toggle = async (name: string): Promise<void> => {
  await fireEvent.press(await dialog().findByRole('checkbox', { name }));
};
async function openToken(): Promise<void> {
  await openForm('New token');
  await type('Token name', TOKEN.name);
}

it('offers no choice while no permission can be limited', async () => {
  api.set('GET /permissions', { status: 200, body: { version: 1, permissions: PERMISSIONS } });
  await openToken();
  expect(dialog().queryByRole('radio', { name: 'All items' })).toBeNull();
  await pressIn('Create token');
  await screen.findByText(SECRET);
  expect(api.sent(CREATE)[0]?.body).not.toHaveProperty('resources');
  expect(api.sent(SELECTABLE)).toEqual([]);
});

it('does not save "Only chosen items" without an item, and says why', async () => {
  await openToken();
  expect(dialog().getByRole('radio', { name: 'All items' })).toBeChecked();
  await pick('Only chosen items');
  await pressIn('Create token');
  expect(dialog().getByText(NEEDED)).toBeOnTheScreen();
  expect(dialog().getByLabelText('Search your items')).toHaveProp('accessibilityHint', NEEDED);
  expect(api.sent(CREATE)).toEqual([]);

  await toggle('TEA');
  expect(dialog().queryByText(NEEDED)).toBeNull();
  expect(dialog().queryByText(REFUSED)).toBeNull();
  await pressIn('Remove: TEA');
  await pressIn('Create token');
  expect(api.sent(CREATE)).toEqual([]);

  await toggle('TEA');
  await pressIn('Create token');
  await screen.findByText(SECRET);
  expect(api.sent(CREATE)[0]?.body).toMatchObject({ resources: { item: ['a'] } });
});

it('finds items by name and on the next page, and keeps what is chosen', async () => {
  await openToken();
  await pick('Only chosen items');
  await toggle('MILK');
  await pressIn('Show more');
  expect(await dialog().findByRole('checkbox', { name: 'COCOA' })).toBeOnTheScreen();
  expect(dialog().queryByRole('button', { name: 'Show more' })).toBeNull();

  await type('Search your items', ' TEA ');
  await waitFor(() => {
    expect(dialog().queryByRole('checkbox', { name: 'COCOA' })).toBeNull();
  });
  await toggle('TEA');
  expect(dialog().getByText('2 chosen items')).toBeOnTheScreen();
  expect(dialog().getByRole('button', { name: 'Remove: MILK' })).toBeOnTheScreen();

  await type('Search your items', 'COFFEE');
  expect(await dialog().findByText('Nothing matches your search.')).toBeOnTheScreen();
});

it('shows how many items an assistant reaches, and names them only in the form', async () => {
  limitAgent('a', 'gone');
  await openForm(CHANGE);
  const row = within(screen.getByTestId(`credential-${AGENT.id}`));
  expect(row.getByText('2 chosen items')).toBeOnTheScreen();
  expect(row.queryByText(/gone/u)).toBeNull();
  expect(await dialog().findByRole('button', { name: 'Remove: TEA' })).toBeOnTheScreen();
  await pressIn('Remove: No longer exists');
  await pressIn('Save');
  await screen.findByText(`The permissions of ${AGENT.label} are saved.`);
  expect(api.sent(PATCH)[0]?.body).toMatchObject({ resources: { item: ['a'] } });
});

it.each([
  ['opens an assistant to all items with null', 'All items', { resources: null }],
  ['leaves an unchanged choice out', 'Only chosen items', {}],
])('%s', async (_name, reach, sent) => {
  limitAgent('a');
  await openForm(CHANGE);
  await type('Your name for this assistant', 'PHONE');
  await pick(reach);
  await pressIn('Save');
  await screen.findByText(`The permissions of ${AGENT.label} are saved.`);
  const { expiresAt } = AGENT;
  expect(api.sent(PATCH)[0]?.body).toEqual({
    label: 'PHONE',
    permissions: ['items:read'],
    expiresAt,
    ...sent,
  });
});

it('does not call an item gone when its name could not be loaded', async () => {
  limitAgent('a');
  api.set(SELECTABLE, refusal(500, 'internal'));
  await openForm(CHANGE);
  expect(await dialog().findByText('Name not loaded')).toBeOnTheScreen();
  expect(dialog().queryByText('No longer exists')).toBeNull();
  expect(await dialog().findByText('Could not load the list.')).toBeOnTheScreen();
});

it('says when the server refuses the choice', async () => {
  limitAgent('a');
  api.set(PATCH, refusal(400, 'invalid_resources'));
  await openForm(CHANGE);
  await toggle('MILK');
  await pressIn('Save');
  expect(await dialog().findByText(REFUSED)).toBeOnTheScreen();
});

it('stops at 100 items', async () => {
  limitAgent(...Array.from({ length: 100 }, (_, at) => `id-${String(at)}`));
  await openForm(CHANGE);
  expect(dialog().getByText(/^You can choose at most 100/u)).toBeOnTheScreen();
  expect(await dialog().findByRole('checkbox', { name: 'TEA' })).toBeDisabled();
});

const limitReadOnly = (): void => {
  const permissions = PERMISSIONS.map((permission) =>
    permission.action === 'read' ? { ...permission, within: 'item' } : permission,
  );
  api.set('GET /permissions', { status: 200, body: { version: 1, permissions } });
};

it('marks the permissions that a choice closes, and does not send them', async () => {
  limitReadOnly();
  await openToken();
  await toggle('Delete items');
  expect(dialog().queryByText('Not available with chosen objects')).toBeNull();
  await pick('Only chosen items');
  await toggle('TEA');
  expect(
    dialog().getByRole('checkbox', { name: /Delete items.*Not available with chosen objects/u }),
  ).toBeOnTheScreen();
  expect(dialog().getByText(/so not saved: Delete items\.$/u)).toBeOnTheScreen();
  await pressIn('Create token');
  await screen.findByText(SECRET);
  expect(api.sent(CREATE)[0]?.body).toMatchObject({
    permissions: ['items:read'],
    resources: { item: ['a'] },
  });
});

it('says that a choice goes away with its last permission, and that all items open', async () => {
  limitReadOnly();
  limitAgent('a');
  await openForm(CHANGE);
  await toggle('See your items');
  const lost = 'No permission uses your choice any more, so it goes away: 1 chosen item.';
  expect(dialog().getByText(lost)).toBeOnTheScreen();
  await toggle('Delete items');
  const opened = `${lost} The remaining permissions then cover everything.`;
  expect(dialog().getByText(opened)).toBeOnTheScreen();
  await pressIn('Save');
  await screen.findByText(`The permissions of ${AGENT.label} are saved.`);
  expect(api.sent(PATCH)[0]?.body).toMatchObject({
    permissions: ['items:delete'],
    resources: null,
  });
});

it('keeps a limit that it does not know, and says so without the name of its type', async () => {
  const agent = { ...AGENT, permissions: ['notes:read'], resources: { note: ['n'] } };
  api.set('GET /agent-grants', { status: 200, body: [agent] });
  api.set(PATCH, refusal(400, 'invalid_resources'));
  await openForm(CHANGE);
  const newer =
    'A limit from a newer version of this app also applies, and you cannot change it here.';
  expect(dialog().getByText(newer)).toBeOnTheScreen();
  expect(dialog().queryByRole('radio', { name: 'Only chosen items' })).toBeNull();
  await type('Your name for this assistant', 'PHONE');
  await pressIn('Save');
  expect(await dialog().findByText(/^The server did not accept these values/u)).toBeOnTheScreen();
  const body = api.sent(PATCH)[0]?.body;
  expect(body).toMatchObject({ label: 'PHONE', permissions: ['notes:read'] });
  expect(body).not.toHaveProperty('resources');
});

it('translates the choice', async () => {
  limitAgent('a', 'gone');
  const open = async () => {
    const page = await showPage();
    const row = within(screen.getByTestId(`credential-${AGENT.id}`));
    await waitFor(() => {
      expect(row.getAllByRole('button')).toHaveLength(2);
    });
    await fireEvent.press(row.getAllByRole('button')[0] ?? row.getByRole('header'));
    await dialog().findByRole('checkbox', { name: 'MILK' });
    await within(screen.getByTestId('chosen-a')).findByText('TEA');
    return page;
  };
  expect(await untranslated(open, [AGENT.clientId, `Client ID: ${AGENT.clientId}`])).toEqual([]);
});
