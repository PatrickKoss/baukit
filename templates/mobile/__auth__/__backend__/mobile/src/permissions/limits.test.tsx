import { StyleSheet } from 'react-native';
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

const CHANGES = 'Most changes per day';
const SPENDING = 'Most to spend per day';
const SPEND = { scope: 'credits:spend', action: 'spend', onByDefault: false };
const PATCH = 'PATCH /agent-grants/grant-1';
const CHANGE = `Change: ${AGENT.label}`;
const RESETS_AT = '2100-01-02T00:00:00Z';
const MIDNIGHT_UTC = new Intl.DateTimeFormat('en', { hour: 'numeric', minute: '2-digit' }).format(
  new Date(RESETS_AT),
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

const offerSpending = (): void => {
  api.set('GET /permissions', {
    status: 200,
    body: { version: 1, permissions: [...PERMISSIONS, SPEND] },
  });
};
const limitAgent = (limits: object): void => {
  api.set('GET /agent-grants', { status: 200, body: [{ ...AGENT, ...limits }] });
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

it('shows the limits of each assistant and token and when the day starts again', async () => {
  limitAgent({ writeLimitPerDay: 20, spendLimitPerDay: 50 });
  await showPage();
  const helper = within(screen.getByTestId(`credential-${AGENT.id}`));
  expect(helper.getByText('Changes per day: at most 20')).toBeOnTheScreen();
  expect(helper.getByText('Spending per day: at most 50')).toBeOnTheScreen();
  expect(helper.getByText(/starts again every day at .*midnight UTC/u)).toBeOnTheScreen();
  const token = within(screen.getByTestId(`credential-${TOKEN.id}`));
  expect(token.getByText('Changes per day: no limit')).toBeOnTheScreen();
  expect(token.queryByText(/Spending|starts again/u)).toBeNull();
});

it('creates a token with a limit from a field with the number keyboard', async () => {
  await openForm('New token');
  const field = dialog().getByLabelText(CHANGES);
  expect(field).toHaveDisplayValue('');
  expect(field).toHaveProp('inputMode', 'numeric');
  const { minHeight } = StyleSheet.flatten<{ minHeight?: number }>(
    field.props['style'] as { minHeight?: number },
  );
  expect(minHeight).toBeGreaterThanOrEqual(44);
  expect(dialog().queryByLabelText(SPENDING)).toBeNull();
  await type('Token name', TOKEN.name);
  await type(CHANGES, '20');
  await pressIn('Create token');
  await screen.findByText(SECRET);
  expect(api.sent('POST /api-tokens')[0]?.body).toMatchObject({ writeLimitPerDay: 20 });
});

it('sends only the limits that changed, and null for a removed one', async () => {
  limitAgent({ writeLimitPerDay: 20, spendLimitPerDay: 50 });
  await openForm(CHANGE);
  await type(CHANGES, '');
  await pressIn('Save');
  await screen.findByText(`The permissions of ${AGENT.label} are saved.`);
  const { label, permissions, expiresAt } = AGENT;
  expect(api.sent(PATCH)[0]?.body).toEqual({
    label,
    permissions,
    expiresAt,
    writeLimitPerDay: null,
  });
});

it('keeps the form open and says what a limit can be', async () => {
  await openForm(CHANGE);
  await type(CHANGES, '1.5');
  await pressIn('Save');
  const error = 'Enter a whole number from 1 to 4,294,967,295.';
  expect(dialog().getByText(error)).toBeOnTheScreen();
  expect(dialog().getByLabelText(CHANGES)).toHaveProp('accessibilityHint', error);
  expect(api.sent(PATCH)).toEqual([]);
});

it.each([
  [CHANGE, 'Save', PATCH],
  ['New token', 'Create token', 'POST /api-tokens'],
])('%s asks for a daily amount as soon as spending is allowed', async (button, save, call) => {
  offerSpending();
  await openForm(button);
  if (call !== PATCH) await type('Token name', TOKEN.name);
  expect(dialog().queryByText(/You need this limit/u)).toBeNull();
  await fireEvent.press(dialog().getByRole('checkbox', { name: 'credits: spend' }));
  expect(dialog().getByText(/You need this limit/u)).toBeOnTheScreen();
  await pressIn(save);
  expect(dialog().getByText(/Enter a whole number/u)).toBeOnTheScreen();
  expect(api.sent(call)).toEqual([]);

  await type(SPENDING, '5');
  await pressIn(save);
  await waitFor(() => {
    expect(api.sent(call)[0]?.body).toMatchObject({ spendLimitPerDay: 5 });
  });
});

it.each([
  [
    refusal(429, 'grant_limit_reached', { limit: 20, resetsAt: RESETS_AT }),
    `The limit for today is used up. It goes on at ${MIDNIGHT_UTC}. You can also raise the limit.`,
  ],
  [
    refusal(409, 'operation_id_reused'),
    'This operation was already sent once, so nothing was done now. Start it again.',
  ],
])('explains a refusal of the daily limits', async (answer, text) => {
  api.set(PATCH, answer);
  await openForm(CHANGE);
  await type(CHANGES, '20');
  await pressIn('Save');
  expect(await dialog().findByText(text)).toBeOnTheScreen();
});

it('translates the limits in the list and in the form', async () => {
  offerSpending();
  limitAgent({ writeLimitPerDay: 20 });
  const names = ['old reports: read', '• old reports: read', 'credits: spend'];
  const open = async () => {
    const page = await showPage();
    const row = within(screen.getByTestId(`credential-${AGENT.id}`));
    await waitFor(() => {
      expect(row.getAllByRole('button')).toHaveLength(2);
    });
    await fireEvent.press(row.getAllByRole('button')[0] ?? row.getByRole('header'));
    await fireEvent.press(dialog().getByRole('checkbox', { name: 'credits: spend' }));
    await fireEvent.press(dialog().getByRole('button', { name: /^(?:Save|Speichern)$/u }));
    return page;
  };
  expect(
    await untranslated(open, [...names, AGENT.clientId, `Client ID: ${AGENT.clientId}`]),
  ).toEqual([]);
});
