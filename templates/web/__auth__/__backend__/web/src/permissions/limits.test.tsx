// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import { untranslated } from '../test-untranslated';
import { AGENT, FakeApi, PERMISSIONS, refusal, REVOKED_AGENT, SECRET, TOKEN } from './test-api';

const mocks = vi.hoisted(() => ({ api: { fetch: vi.fn() } }));
vi.mock('../api', () => ({
  apiFetch: Object.assign((...request: unknown[]): unknown => mocks.api.fetch(...request), {
    accountBound: true,
  }),
}));
vi.mock('../auth', () => ({ authClient: { providerLabel: 'KEYCLOAK' } }));

import { PermissionsPage } from './permissions-page';

const CHANGES = 'Most changes per day';
const SPENDING = 'Most to spend per day';
const SPEND = { scope: 'credits:spend', action: 'spend', onByDefault: false };
const PATCH = 'PATCH /agent-grants/grant-1';
const SESSION: Parameters<typeof PermissionsPage>[0]['session'] = {
  authenticated: true,
  finishingSignIn: false,
  sessionUnavailable: false,
  signIn: () => Promise.resolve(),
  signInRefusal: undefined,
  user: { id: 'alice', subject: 'alice' },
};
const MIDNIGHT_UTC = new Intl.DateTimeFormat(navigator.language, { timeStyle: 'short' }).format(
  Date.parse('2026-12-31T00:00:00Z'),
);

let api: FakeApi;

beforeEach(() => {
  vi.useFakeTimers({ now: Date.parse('2026-12-30T12:00:00Z'), toFake: ['Date'] });
  api = new FakeApi();
  mocks.api.fetch.mockImplementation(api.fetch);
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

const offerSpending = (): void => {
  api.set('GET /permissions', {
    status: 200,
    body: { version: 1, permissions: [...PERMISSIONS, SPEND] },
  });
};
const limitAgent = (limits: object): void => {
  api.set('GET /agent-grants', { status: 200, body: [{ ...AGENT, ...limits }, REVOKED_AGENT] });
};

async function openForm(button: string) {
  render(<PermissionsPage session={SESSION} />);
  await screen.findByRole('heading', { name: TOKEN.name });
  fireEvent.click(await screen.findByRole('button', { name: button }));
  const form = within(screen.getByRole('dialog'));
  return {
    ...form,
    type: (label: string, value: string): void => {
      fireEvent.change(form.getByLabelText(label), { target: { value } });
    },
    press: (name: string): void => {
      fireEvent.click(form.getByRole('button', { name }));
    },
  };
}
const openChange = () => openForm(`Change: ${AGENT.label}`);

const entry = (name: string) =>
  within(screen.getByRole('heading', { name }).closest('li') ?? document.body);

it('shows the limits of each assistant and token and when the day starts again', async () => {
  limitAgent({ writeLimitPerDay: 1500, spendLimitPerDay: 50 });
  render(<PermissionsPage session={SESSION} />);
  await screen.findByRole('heading', { name: AGENT.label });
  await screen.findByRole('heading', { name: TOKEN.name });
  const helper = entry(AGENT.label);
  expect(helper.getByText('Changes per day: at most 1,500')).toBeTruthy();
  expect(helper.getByText('Spending per day: at most 50')).toBeTruthy();
  expect(helper.getByText(/starts again/u).textContent).toContain(MIDNIGHT_UTC);
  const token = entry(TOKEN.name);
  expect(token.getByText('Changes per day: no limit')).toBeTruthy();
  expect(token.queryByText(/Spending|starts again/u)).toBeNull();
});

it('creates a token with a limit for its changes', async () => {
  const form = await openForm('New token');
  expect(form.getByLabelText<HTMLInputElement>(CHANGES).value).toBe('');
  expect(form.queryByLabelText(SPENDING)).toBeNull();
  form.type('Token name', TOKEN.name);
  form.type(CHANGES, '20');
  form.press('Create token');
  await screen.findByText(SECRET);
  expect(api.sent('POST /api-tokens')[0]?.body).toMatchObject({ writeLimitPerDay: 20 });
});

it('sends only the limits that changed, and null for a removed one', async () => {
  limitAgent({ writeLimitPerDay: 20, spendLimitPerDay: 50 });
  const form = await openChange();
  expect(form.getByRole('group', { name: 'Limits per day' }).textContent).toContain(MIDNIGHT_UTC);
  form.type(CHANGES, '');
  form.press('Save');
  await screen.findByText(`The permissions of ${AGENT.label} are saved.`);
  const { label, permissions, expiresAt } = AGENT;
  expect(api.sent(PATCH)[0]?.body).toEqual({
    label,
    permissions,
    expiresAt,
    writeLimitPerDay: null,
  });
});

it('keeps the form open and focuses a limit that is no whole number', async () => {
  const form = await openChange();
  form.type(CHANGES, '1.5');
  form.press('Save');
  const field = form.getByLabelText(CHANGES);
  expect(document.activeElement).toBe(field);
  const error = form.getByText('Enter a whole number from 1 to 4,294,967,295.');
  expect(field.getAttribute('aria-describedby')?.split(' ')).toContain(error.id);
  expect(field.getAttribute('inputmode')).toBe('numeric');
  expect(api.sent(PATCH)).toEqual([]);
});

it.each([
  [`Change: ${AGENT.label}`, 'Save', PATCH],
  ['New token', 'Create token', 'POST /api-tokens'],
])('%s asks for a daily amount as soon as spending is allowed', async (button, save, call) => {
  offerSpending();
  const form = await openForm(button);
  if (call !== PATCH) form.type('Token name', TOKEN.name);
  expect(form.queryByText(/You need this limit/u)).toBeNull();
  fireEvent.click(form.getByRole('checkbox', { name: 'credits: spend' }));
  expect(form.getByText(/You need this limit/u)).toBeTruthy();
  form.press(save);
  expect(document.activeElement).toBe(form.getByLabelText(SPENDING));
  expect(api.sent(call)).toEqual([]);

  form.type(SPENDING, '5');
  form.press(save);
  await vi.waitFor(() => {
    expect(api.sent(call)[0]?.body).toMatchObject({ spendLimitPerDay: 5 });
  });
});

it.each([
  [
    refusal(429, 'grant_limit_reached', { limit: 20, resetsAt: '2026-12-31T00:00:00Z' }),
    `The limit for today is used up. It goes on at ${MIDNIGHT_UTC}.`,
  ],
  [refusal(409, 'operation_id_reused'), 'This operation was already sent once'],
])('explains a refusal of the daily limits', async (answer, text) => {
  api.set(PATCH, answer);
  const form = await openChange();
  form.type(CHANGES, '20');
  form.press('Save');
  expect((await form.findByRole('alert')).textContent).toContain(text);
  expect(untranslated([AGENT.clientId, 'old reports: read'])).not.toContain(text);
});

it('translates the limits in the list and in the form', async () => {
  offerSpending();
  limitAgent({ writeLimitPerDay: 20 });
  const form = await openChange();
  form.type(CHANGES, 'x');
  fireEvent.click(form.getByRole('checkbox', { name: 'credits: spend' }));
  form.press('Save');
  const names = ['old reports: read', 'credits: spend', `Client ID: ${AGENT.clientId}`];
  expect(untranslated(names)).toEqual([]);
});
