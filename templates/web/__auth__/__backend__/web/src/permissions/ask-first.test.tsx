// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import { untranslated } from '../test-untranslated';
import { AGENT, FakeApi, PERMISSIONS, REVOKED_AGENT, SECRET, TOKEN } from './test-api';

const mocks = vi.hoisted(() => ({ api: { fetch: vi.fn() } }));
vi.mock('../api', () => ({
  apiFetch: Object.assign((...request: unknown[]): unknown => mocks.api.fetch(...request), {
    accountBound: true,
  }),
}));
vi.mock('../auth', () => ({ authClient: { providerLabel: 'KEYCLOAK' } }));

import { PermissionsPage } from './permissions-page';

const PATCH = 'PATCH /agent-grants/grant-1';
const ASK_DELETE = 'Ask me first: Delete items';
const ASKABLE = PERMISSIONS.map((permission) =>
  permission.scope === 'items:delete' ? { ...permission, askable: true } : permission,
);
const SESSION: Parameters<typeof PermissionsPage>[0]['session'] = {
  authenticated: true,
  finishingSignIn: false,
  sessionUnavailable: false,
  signIn: () => Promise.resolve(),
  signInRefusal: undefined,
  user: { id: 'alice', subject: 'alice' },
};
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

const offerAskFirst = (): void => {
  api.set('GET /permissions', { status: 200, body: { permissions: ASKABLE } });
};
const answerAgent = (fields: object): void => {
  api.set('GET /agent-grants', { status: 200, body: [{ ...AGENT, ...fields }, REVOKED_AGENT] });
};

async function openForm(button: string) {
  render(<PermissionsPage session={SESSION} />);
  await screen.findByRole('heading', { name: TOKEN.name });
  fireEvent.click(await screen.findByRole('button', { name: button }));
  const form = within(screen.getByRole('dialog'));
  return {
    ...form,
    toggle: (name: string): void => {
      fireEvent.click(form.getByRole('checkbox', { name }));
    },
    press: (name: string): void => {
      fireEvent.click(form.getByRole('button', { name }));
    },
  };
}
const openChange = () => openForm(`Change: ${AGENT.label}`);

const entry = (name: string) =>
  within(screen.getByRole('heading', { name }).closest('li') ?? document.body);

const isChecked = (box: HTMLElement): boolean => (box as HTMLInputElement).checked;

it('creates a token that asks only when the user switches it on', async () => {
  offerAskFirst();
  const form = await openForm('New token');
  expect(form.queryByRole('group', { name: 'Ask me first' })).toBeNull();
  fireEvent.change(form.getByLabelText('Token name'), { target: { value: TOKEN.name } });
  form.toggle('Delete items');
  const group = form.getByRole('group', { name: 'Ask me first' });
  const help = document.getElementById(group.getAttribute('aria-describedby') ?? '');
  expect(help?.textContent).toContain('until you approve it');
  expect(help?.textContent).toContain('a program that cannot wait');
  expect(isChecked(form.getByRole('checkbox', { name: ASK_DELETE }))).toBe(false);
  form.toggle(ASK_DELETE);
  form.press('Create token');
  await screen.findByText(SECRET);
  expect(api.sent('POST /api-tokens')[0]?.body).toMatchObject({ askFirst: ['items:delete'] });
});

it('asks for a permission that an assistant gets, unless the user switches it off', async () => {
  offerAskFirst();
  answerAgent({ askFirst: [] });
  const form = await openChange();
  form.toggle('Delete items');
  expect(isChecked(form.getByRole('checkbox', { name: ASK_DELETE }))).toBe(true);
  expect(form.queryByText(/a program that cannot wait/u)).toBeNull();
  form.press('Save');
  await screen.findByText(`The permissions of ${AGENT.label} are saved.`);
  expect(api.sent(PATCH)[0]?.body).toMatchObject({ askFirst: ['items:delete'] });
});

it('shows which permissions ask and keeps one that this version does not know', async () => {
  offerAskFirst();
  const permissions = [...AGENT.permissions, 'items:delete'];
  answerAgent({ permissions, askFirst: ['items:delete', 'old-reports:read'] });
  const form = await openChange();
  const row = within(
    screen.getByRole('heading', { name: AGENT.label, hidden: true }).closest('li') ??
      document.body,
  );
  expect(row.getByText('Asks you first: Delete items and old reports: read')).toBeTruthy();
  const unknown = form.getByRole('checkbox', { name: 'Ask me first: old reports: read' });
  expect(isChecked(unknown)).toBe(true);
  form.toggle(ASK_DELETE);
  form.press('Save');
  await screen.findByText(`The permissions of ${AGENT.label} are saved.`);
  expect(api.sent(PATCH)[0]?.body).toMatchObject({ permissions, askFirst: ['old-reports:read'] });
});

it.each([
  ['the list of permissions', PERMISSIONS, { askFirst: [] }],
  ['the assistant', ASKABLE, {}],
])('offers nothing when %s comes from a server without the question', async (_, known, fields) => {
  api.set('GET /permissions', { status: 200, body: { permissions: known } });
  answerAgent(fields);
  const form = await openChange();
  form.toggle('Delete items');
  expect(form.queryByRole('checkbox', { name: ASK_DELETE })).toBeNull();
  form.press('Save');
  await screen.findByText(`The permissions of ${AGENT.label} are saved.`);
  expect(api.sent(PATCH)[0]?.body).not.toHaveProperty('askFirst');
});

it.each([`Change: ${AGENT.label}`, 'New token'])('translates the question in %s', async (button) => {
  offerAskFirst();
  answerAgent({ permissions: ['items:delete'], askFirst: ['items:delete'] });
  const form = await openForm(button);
  if (button === 'New token') form.toggle('Delete items');
  expect(form.getByRole('checkbox', { name: ASK_DELETE })).toBeTruthy();
  expect(untranslated([`Client ID: ${AGENT.clientId}`])).toEqual([]);
});
