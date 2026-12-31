import { act, cleanup, fireEvent, screen, waitFor, within } from '@testing-library/react-native';
import { Stack } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import PermissionsRoute from '../../app/settings/permissions';
import { initializeI18n } from '../localization/i18n';
import {
  AGENT,
  ENDED_QUESTION,
  FakeApi,
  QUESTION,
  refusal,
  TOKEN,
  type Body,
} from '../test/permissions-api';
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

const NAME = 'Delete an item, "BOOK"';
const APPROVE = `Approve: ${NAME}`;
const APPROVE_CALL = 'POST /pending-actions/action-1/approve';
const REJECT_CALL = 'POST /pending-actions/action-1/reject';
const DECIDED_AT = '2026-12-20T11:00:00Z';

const app = {
  _layout: () => <Stack />,
  index: () => null,
  'settings/permissions': PermissionsRoute,
};
let api: FakeApi;

const ask = (...questions: Body<'GET /pending-actions'>): void => {
  api.set('GET /pending-actions', { status: 200, body: questions });
};

beforeEach(async () => {
  await initializeI18n('en');
  await act(() => {
    confirmApiSession({ accessToken: 'alice', profileId: 'alice' });
  });
  api = new FakeApi();
  ask(QUESTION);
  mockFetch.mockImplementation((...request) =>
    api.fetch(...(request as Parameters<FakeApi['fetch']>)),
  );
});
afterEach(cleanup);

async function showPage() {
  const page = renderRouter(app, { initialUrl: '/settings/permissions' });
  await page;
  await screen.findByTestId(`credential-${AGENT.id}`);
  await screen.findByTestId(`credential-${TOKEN.id}`);
  await waitFor(() => {
    expect(screen.queryByText(/^(?:Loading the questions|Die Fragen werden)/u)).toBeNull();
  });
  return page;
}

const question = (id = QUESTION.id) => within(screen.getByTestId(`question-${id}`));
const press = async (name: string): Promise<void> => {
  await fireEvent.press(screen.getByRole('button', { name }));
};
async function approve(): Promise<void> {
  await press(APPROVE);
  await fireEvent(screen.getByTestId('dialog'), 'show');
  expect(api.sent(APPROVE_CALL)).toEqual([]);
  const dialog = within(screen.getByTestId('dialog'));
  await fireEvent.press(dialog.getByRole('button', { name: 'Approve' }));
}

it('shows what is asked, about what, by whom and until when', async () => {
  await showPage();
  expect(question().getByRole('header', { name: 'Delete an item' })).toBeOnTheScreen();
  expect(question().getByText('BOOK')).toBeOnTheScreen();
  expect(question().getByText(/^Asked by HELPER on /u)).toBeOnTheScreen();
  expect(question().getByText(/^Waits for your answer until /u)).toBeOnTheScreen();
});

it('says when nobody asks', async () => {
  ask();
  await showPage();
  expect(screen.getByText('No assistant and no API token waits for an answer.')).toBeOnTheScreen();
});

it('approves only after the person confirmed it', async () => {
  await showPage();
  const done = { ...ENDED_QUESTION, state: 'done' as const, decidedAt: DECIDED_AT };
  api.set(APPROVE_CALL, { status: 200, body: done });
  ask(done);
  await approve();
  expect(await screen.findByText(`Approved: ${NAME}.`)).toBeOnTheScreen();
  expect(await question().findByText(/^You approved it on /u)).toBeOnTheScreen();
  expect(api.sent(APPROVE_CALL)).toHaveLength(1);
  expect(screen.queryByRole('button', { name: APPROVE })).toBeNull();
});

it('rejects with one press', async () => {
  await showPage();
  const rejected = { ...ENDED_QUESTION, state: 'rejected' as const, decidedAt: DECIDED_AT };
  api.set(REJECT_CALL, { status: 200, body: rejected });
  ask(rejected);
  await press(`Reject: ${NAME}`);
  expect(await screen.findByText(`Rejected: ${NAME}. Nothing was changed.`)).toBeOnTheScreen();
  expect(await question().findByText(/^You rejected it on /u)).toBeOnTheScreen();
  expect(api.sent(REJECT_CALL)).toHaveLength(1);
});

it.each([
  ['action_decided', { state: 'done' }, /^You already approved this/u],
  ['action_decided', { state: 'rejected' }, /^You already rejected this/u],
  ['action_decided', { state: 'cancelled' }, /^This question has ended/u],
  ['action_outdated', {}, /^This changed after the question, so nothing was done/u],
])('closes the dialog when the API answers %s %j', async (code, details, text) => {
  api.set(APPROVE_CALL, refusal(409, code, details));
  await showPage();
  await approve();
  expect(await screen.findByText(text)).toBeOnTheScreen();
  expect(screen.queryByTestId('dialog')).toBeNull();
  await waitFor(() => {
    expect(api.sent('GET /pending-actions')).toHaveLength(2);
  });
});

it('keeps the question and the dialog when the daily limit is reached', async () => {
  api.set(APPROVE_CALL, refusal(429, 'grant_limit_reached', { resetsAt: '2100-01-02T00:00:00Z' }));
  await showPage();
  await approve();
  const dialog = within(screen.getByTestId('dialog'));
  expect(await dialog.findByText(/limit/u)).toBeOnTheScreen();
  expect(screen.queryByText(/server detail/u)).toBeNull();
});

it.each([
  ['changed', { outdated: true }, NAME, /^This changed after the question/u],
  [
    'went away',
    { outdated: true, target: { id: 'item-1' } },
    'Delete an item',
    /^This no longer exists/u,
  ],
  [
    'has a kind without a text',
    { kind: 'report.send', permissions: ['reports:send'] },
    'Something that this version of the app does not know, "BOOK"',
    '• reports: send',
  ],
])('offers only the rejection when the object %s', async (_what, change, name, text) => {
  ask({ ...QUESTION, ...change });
  await showPage();
  expect(question().getByText(text)).toBeOnTheScreen();
  expect(question().getByRole('button', { name: `Reject: ${name}` })).toBeOnTheScreen();
  expect(question().queryByRole('button', { name: /^Approve/u })).toBeNull();
});

it('says that an approved message was not sent', async () => {
  const refusedSend = { at: DECIDED_AT, code: 'credential_revoked' };
  ask({ ...ENDED_QUESTION, state: 'done' as const, decidedAt: DECIDED_AT, refusedSend });
  await showPage();
  expect(question().getByText(/^It was not sent, because /u)).toBeOnTheScreen();
  expect(screen.queryByText(/credential_revoked/u)).toBeNull();
});

it('offers a retry when the questions do not load', async () => {
  api.set('GET /pending-actions', refusal(500, 'internal'));
  await showPage();
  expect(await screen.findByText('Could not load the questions for you.')).toBeOnTheScreen();
  ask(QUESTION);
  await press('Try again');
  expect(await screen.findByRole('button', { name: APPROVE })).toBeOnTheScreen();
});

it('translates every state of a question', async () => {
  const ended = { ...ENDED_QUESTION, decidedAt: DECIDED_AT };
  ask(
    QUESTION,
    { ...QUESTION, id: 'action-2', via: 'api_token', viaId: 'gone', outdated: true },
    { ...QUESTION, id: 'action-3', kind: 'report.send', target: { id: 'r' }, outdated: true },
    { ...ended, id: 'action-4', viaId: 'gone', state: 'cancelled' },
    { ...ended, id: 'action-5', state: 'rejected' },
    { ...ended, id: 'action-6', state: 'done', refusedSend: { at: DECIDED_AT, code: 'gone' } },
  );
  const names = [
    AGENT.clientId,
    `Client ID: ${AGENT.clientId}`,
    'old reports: read',
    '• old reports: read',
  ];
  expect(await untranslated(showPage, names)).toEqual([]);
});
