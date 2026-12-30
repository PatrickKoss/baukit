import { StyleSheet } from 'react-native';
import { act, cleanup, fireEvent, screen, within } from '@testing-library/react-native';
import { Stack } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import PermissionsRoute from '../../app/settings/permissions';
import { initializeI18n } from '../localization/i18n';
import { AGENT, FakeApi, PERMISSIONS, SECRET, TOKEN } from '../test/permissions-api';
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

const PATCH = 'PATCH /agent-grants/grant-1';
const CHANGE = `Change: ${AGENT.label}`;
const SAVED = `The permissions of ${AGENT.label} are saved.`;
const ASK_DELETE = 'Ask me first: Delete items';
const ASKABLE = PERMISSIONS.map((permission) =>
  permission.scope === 'items:delete' ? { ...permission, askable: true } : permission,
);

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
  mockFetch.mockImplementation((...request) =>
    api.fetch(...(request as Parameters<FakeApi['fetch']>)),
  );
});
afterEach(cleanup);

const offerAskFirst = (): void => {
  api.set('GET /permissions', { status: 200, body: { version: 1, permissions: ASKABLE } });
};
const answerAgent = (fields: object): void => {
  api.set('GET /agent-grants', { status: 200, body: [{ ...AGENT, ...fields }] });
};

async function showPage() {
  const page = renderRouter(app, { initialUrl: '/settings/permissions' });
  await page;
  await screen.findByTestId(`credential-${AGENT.id}`);
  await screen.findByTestId(`credential-${TOKEN.id}`);
  return page;
}

const dialog = () => within(screen.getByTestId('dialog'));
const toggle = async (name: string): Promise<void> => {
  await fireEvent.press(dialog().getByRole('checkbox', { name }));
};
const pressIn = async (name: string): Promise<void> => {
  await fireEvent.press(dialog().getByRole('button', { name }));
};
async function openForm(button: string): Promise<void> {
  await showPage();
  await fireEvent.press(await screen.findByRole('button', { name: button }));
  await fireEvent(screen.getByTestId('dialog'), 'show');
}

it('creates a token that asks only when the user switches it on', async () => {
  offerAskFirst();
  await openForm('New token');
  expect(dialog().queryByText('Ask me first')).toBeNull();
  await fireEvent.changeText(dialog().getByLabelText('Token name'), TOKEN.name);
  await toggle('Delete items');
  expect(dialog().getByRole('header', { name: 'Ask me first' })).toBeOnTheScreen();
  expect(dialog().getByText(/a program that cannot wait/u)).toBeOnTheScreen();
  const asks = dialog().getByRole('checkbox', { name: ASK_DELETE });
  expect(asks).not.toBeChecked();
  const { minHeight } = StyleSheet.flatten<{ minHeight?: number }>(
    asks.props['style'] as { minHeight?: number },
  );
  expect(minHeight).toBeGreaterThanOrEqual(44);
  await toggle(ASK_DELETE);
  await pressIn('Create token');
  await screen.findByText(SECRET);
  expect(api.sent('POST /api-tokens')[0]?.body).toMatchObject({ askFirst: ['items:delete'] });
});

it('asks for a permission that an assistant gets, unless the user switches it off', async () => {
  offerAskFirst();
  answerAgent({ askFirst: [] });
  await openForm(CHANGE);
  await toggle('Delete items');
  expect(dialog().getByRole('checkbox', { name: ASK_DELETE })).toBeChecked();
  expect(dialog().queryByText(/a program that cannot wait/u)).toBeNull();
  await pressIn('Save');
  await screen.findByText(SAVED);
  expect(api.sent(PATCH)[0]?.body).toMatchObject({ askFirst: ['items:delete'] });
});

it('shows which permissions ask and keeps one that this version does not know', async () => {
  offerAskFirst();
  const permissions = [...AGENT.permissions, 'items:delete'];
  answerAgent({ permissions, askFirst: ['items:delete', 'old-reports:read'] });
  await openForm(CHANGE);
  expect(
    screen.getByText('Asks you first: Delete items, old reports: read', {
      includeHiddenElements: true,
    }),
  ).toBeTruthy();
  expect(dialog().getByRole('checkbox', { name: 'Ask me first: old reports: read' })).toBeChecked();
  await toggle(ASK_DELETE);
  await pressIn('Save');
  await screen.findByText(SAVED);
  expect(api.sent(PATCH)[0]?.body).toMatchObject({ permissions, askFirst: ['old-reports:read'] });
});

it.each([
  ['the list of permissions', PERMISSIONS, { askFirst: [] }],
  ['the assistant', ASKABLE, { askFirst: undefined }],
])('offers nothing when %s comes from a server without the question', async (_, known, fields) => {
  api.set('GET /permissions', { status: 200, body: { version: 1, permissions: known } });
  answerAgent(fields);
  await openForm(CHANGE);
  await toggle('Delete items');
  expect(dialog().queryByRole('checkbox', { name: ASK_DELETE })).toBeNull();
  await pressIn('Save');
  await screen.findByText(SAVED);
  expect(api.sent(PATCH)[0]?.body).not.toHaveProperty('askFirst');
});

it('translates the question in the list and in the form of a token', async () => {
  offerAskFirst();
  answerAgent({ permissions: ['items:delete'], askFirst: ['items:delete'] });
  const open = async () => {
    const page = await showPage();
    await fireEvent.press(
      await screen.findByRole('button', { name: /^(?:New token|Neues Token)$/u }),
    );
    await fireEvent.press(
      dialog().getByRole('checkbox', { name: /^(?:Delete items|Einträge löschen)$/u }),
    );
    expect(dialog().getAllByText(/: (?:Delete items|Einträge löschen)$/u)).toHaveLength(1);
    return page;
  };
  expect(await untranslated(open, [AGENT.clientId, `Client ID: ${AGENT.clientId}`])).toEqual([]);
});
