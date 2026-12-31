// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import axe from 'axe-core';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import { untranslated } from '../test-untranslated';
import { AGENT, FakeApi, refusal, REVOKED_AGENT, SECRET, TOKEN, unreadable } from './test-api';

const mocks = vi.hoisted(() => ({ api: { fetch: vi.fn() } }));
vi.mock('../api', () => ({
  apiFetch: Object.assign((...request: unknown[]): unknown => mocks.api.fetch(...request), {
    accountBound: true,
  }),
}));
vi.mock('../auth', () => ({ authClient: { providerLabel: 'KEYCLOAK' } }));

import { PermissionsPage } from './permissions-page';

type Session = Parameters<typeof PermissionsPage>[0]['session'];

const signedIn = (id: string): Session => ({
  authenticated: true,
  finishingSignIn: false,
  sessionUnavailable: false,
  signIn: () => Promise.resolve(),
  signInRefusal: undefined,
  user: { id, subject: id },
});

const SIGNED_OUT: Session = { ...signedIn(''), authenticated: false, user: undefined };
const NAMES = [AGENT.clientId, `Client ID: ${AGENT.clientId}`, 'old reports: read', SECRET];

let api: FakeApi;

function serve(next: FakeApi): void {
  api = next;
  mocks.api.fetch.mockImplementation(next.fetch);
}

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  serve(new FakeApi());
});
afterEach(() => {
  cleanup();
  Reflect.deleteProperty(navigator, 'clipboard');
});

async function openPage() {
  const view = render(<PermissionsPage session={signedIn('alice')} />);
  await screen.findByRole('button', { name: 'New token' });
  await screen.findByRole('heading', { name: AGENT.label });
  await screen.findByRole('heading', { name: TOKEN.name });
  return view;
}

const press = (name: string): void => {
  fireEvent.click(screen.getByRole('button', { name }));
};
const pressIn = (dialog: HTMLElement, name: string): void => {
  fireEvent.click(within(dialog).getByRole('button', { name }));
};
const box = (dialog: HTMLElement, name: string) =>
  within(dialog).getByRole<HTMLInputElement>('checkbox', { name });
const entry = (name: string): HTMLElement => {
  const item = screen.getByRole('heading', { name }).closest('li');
  if (item === null) throw new Error(`${name} is not in a list.`);
  return item;
};

async function createToken(name = 'BACKUP') {
  press('New token');
  const dialog = screen.getByRole('dialog', { name: 'Create an API token' });
  fireEvent.change(within(dialog).getByLabelText('Token name'), { target: { value: name } });
  pressIn(dialog, 'Create token');
  await screen.findByText(SECRET);
}

it('shows what each assistant and token may do and until when', async () => {
  await openPage();
  const helper = within(entry(AGENT.label));
  expect(helper.getByText('See your items')).toBeTruthy();
  expect(helper.getByText('old reports: read')).toBeTruthy();
  expect(helper.getByText(`Client ID: ${AGENT.clientId}`)).toBeTruthy();
  expect(helper.getByText(/^Active until /u)).toBeTruthy();
  expect(within(entry(REVOKED_AGENT.label)).getByText(/^Revoked on /u)).toBeTruthy();
  expect(within(entry(TOKEN.name)).getByText(`Starts with ${TOKEN.displayPrefix}`)).toBeTruthy();
});

it('says that there are no assistants and no tokens', async () => {
  api.set('GET /agent-grants', { status: 200, body: [] });
  api.set('GET /api-tokens', { status: 200, body: [] });
  render(<PermissionsPage session={signedIn('alice')} />);
  expect(await screen.findByText('No assistant is connected.')).toBeTruthy();
  expect(await screen.findByText('You have no API tokens.')).toBeTruthy();
});

it('creates a token with the default permissions and shows its secret only until it is hidden', async () => {
  const { unmount } = await openPage();
  await createToken();
  expect(api.sent('POST /api-tokens').map(({ body }) => body)).toEqual([
    { name: 'BACKUP', permissions: ['items:read'], expiresInDays: 90 },
  ]);
  expect(screen.queryByRole('dialog')).toBeNull();
  const heading = screen.getByRole('heading', { name: 'Your new token BACKUP' });
  await waitFor(() => {
    expect(document.activeElement).toBe(heading);
  });
  const stored = JSON.stringify([Object.entries(localStorage), Object.entries(sessionStorage)]);
  expect(stored + window.location.href).not.toContain(SECRET);

  press('Hide token');
  expect(screen.queryByText(SECRET)).toBeNull();
  expect(document.activeElement).toBe(screen.getByRole('button', { name: 'New token' }));

  await createToken();
  fireEvent(window, new Event('pagehide'));
  expect(screen.queryByText(SECRET)).toBeNull();

  await createToken();
  unmount();
  await openPage();
  expect(screen.queryByText(SECRET)).toBeNull();
});

it.each([
  ['works', () => Promise.resolve(), 'status', 'The token is copied.'],
  [
    'fails',
    () => Promise.reject(new Error('denied')),
    'alert',
    'Copying did not work. Select the token and copy it.',
  ],
] as const)('says when copying the token %s', async (_, writeText, role, text) => {
  const clipboard = vi.fn<(text: string) => Promise<void>>(writeText);
  Object.defineProperty(navigator, 'clipboard', {
    configurable: true,
    value: { writeText: clipboard },
  });
  await openPage();
  await createToken();
  press('Copy token');
  const said = await screen.findByText(text);
  expect(said.getAttribute('role')).toBe(role);
  expect(clipboard).toHaveBeenCalledWith(SECRET);
});

it('keeps the token form open and names the field when something is missing', async () => {
  await openPage();
  press('New token');
  const dialog = screen.getByRole('dialog');
  fireEvent.click(box(dialog, 'See your items'));
  pressIn(dialog, 'Create token');
  const name = within(dialog).getByLabelText('Token name');
  expect(name.getAttribute('aria-invalid')).toBe('true');
  expect(document.activeElement).toBe(name);
  expect(within(dialog).getByText('Choose at least one permission.')).toBeTruthy();
  expect(api.sent('POST /api-tokens')).toEqual([]);
  fireEvent.click(box(dialog, 'See your items'));
  expect(within(dialog).queryByText('Choose at least one permission.')).toBeNull();
});

it('keeps the form and the reason when the server refuses a token', async () => {
  api.set('POST /api-tokens', refusal(409, 'api_token_limit_reached', { limit: 20 }));
  await openPage();
  press('New token');
  const dialog = screen.getByRole('dialog');
  fireEvent.change(within(dialog).getByLabelText('Token name'), { target: { value: 'NEW' } });
  pressIn(dialog, 'Create token');
  expect((await within(dialog).findByRole('alert')).textContent).toMatch(/Revoke one first/u);
  expect(within(dialog).getByLabelText<HTMLInputElement>('Token name').value).toBe('NEW');
  expect(document.body.textContent).not.toContain('server detail');
});

it('says that a token may exist when its answer is unreadable, and shows it in the list', async () => {
  api.set('GET /api-tokens', { status: 200, body: [] });
  api.set('POST /api-tokens', unreadable(201, { ...TOKEN, id: 1, token: SECRET }));
  render(<PermissionsPage session={signedIn('alice')} />);
  fireEvent.click(await screen.findByRole('button', { name: 'New token' }));
  const dialog = screen.getByRole('dialog');
  fireEvent.change(within(dialog).getByLabelText('Token name'), { target: { value: 'BACKUP' } });
  api.set('GET /api-tokens', { status: 200, body: [TOKEN] });
  pressIn(dialog, 'Create token');
  expect((await within(dialog).findByRole('alert')).textContent).toMatch(/may exist.*revoke it/u);
  expect(untranslated(NAMES)).toEqual([]);
  pressIn(dialog, 'Cancel');
  expect(await screen.findByRole('button', { name: `Revoke: ${TOKEN.name}` })).toBeTruthy();
  expect(screen.getByRole('alert').textContent).toMatch(/may exist.*revoke it/u);
  expect(document.body.textContent).not.toContain(SECRET);
});

it('warns about a risky permission and ticks read with write', async () => {
  await openPage();
  press('New token');
  const dialog = screen.getByRole('dialog');
  fireEvent.click(box(dialog, 'See your items'));
  fireEvent.click(box(dialog, 'Create and change items'));
  expect(box(dialog, 'See your items').checked).toBe(true);
  expect(within(dialog).queryByText(/hard to undo/u)).toBeNull();
  fireEvent.click(box(dialog, 'Delete items'));
  expect(within(dialog).getByText(/hard to undo/u).textContent).toContain('Delete items');
  expect(within(dialog).getByRole('group', { name: 'Delete' })).toBeTruthy();
});

it('removes a permission the app no longer offers and sends the other values unchanged', async () => {
  await openPage();
  press(`Change: ${AGENT.label}`);
  const dialog = screen.getByRole('dialog', { name: `Change ${AGENT.label}` });
  expect(within(dialog).getByRole('group', { name: 'No longer offered' })).toBeTruthy();
  fireEvent.click(box(dialog, 'old reports: read'));
  pressIn(dialog, 'Save');

  expect(await screen.findByText(`The permissions of ${AGENT.label} are saved.`)).toBeTruthy();
  expect(api.sent('PATCH /agent-grants/grant-1').map(({ body }) => body)).toEqual([
    { label: AGENT.label, permissions: ['items:read'], expiresAt: AGENT.expiresAt },
  ]);
  await waitFor(() => {
    expect(document.activeElement).toBe(
      screen.getByRole('heading', { name: 'Connected assistants' }),
    );
  });
  await waitFor(() => {
    expect(api.sent('GET /agent-grants')).toHaveLength(2);
  });
});

it('sends nothing when the form is saved without a change', async () => {
  await openPage();
  press(`Change: ${AGENT.label}`);
  pressIn(screen.getByRole('dialog'), 'Save');
  expect(screen.queryByRole('dialog')).toBeNull();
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
  press(button);
  const dialog = screen.getByRole('dialog');
  expect(document.activeElement).toBe(within(dialog).getByRole('button', { name: 'Cancel' }));
  pressIn(dialog, 'Cancel');
  expect(api.sent(call)).toEqual([]);

  press(button);
  pressIn(screen.getByRole('dialog'), confirm);
  const said = await screen.findByText(result);
  expect(said.getAttribute('role')).toBe('status');
  expect(api.sent(call)).toHaveLength(1);
  await waitFor(() => {
    expect(document.activeElement?.tagName).toBe('H2');
  });
});

it('says that reconnecting brings the default permissions', async () => {
  await openPage();
  press(`Reconnect: ${REVOKED_AGENT.label}`);
  expect(screen.getByRole('dialog').textContent).toContain('comes back with the default');
});

it('sends one request for two presses and shows a late failure after the dialog closed', async () => {
  api.set('DELETE /agent-grants/grant-1', refusal(500, 'internal'));
  const release = api.hold('DELETE /agent-grants/grant-1');
  await openPage();
  press(`Revoke: ${AGENT.label}`);
  const dialog = screen.getByRole('dialog');
  pressIn(dialog, 'Revoke');
  pressIn(dialog, 'Revoke');
  pressIn(dialog, 'Cancel');
  await act(async () => {
    release();
    await Promise.resolve();
  });
  expect((await screen.findByRole('alert')).textContent).toMatch(/That did not work/u);
  expect(api.sent('DELETE /agent-grants/grant-1')).toHaveLength(1);
});

it.each([
  ['GET /permissions', 'Could not load the list of permissions.'],
  ['GET /agent-grants', 'Could not load your assistants.'],
  ['GET /api-tokens', 'Could not load your API tokens.'],
] as const)('offers a retry when %s fails and keeps the rest', async (call, text) => {
  api.set(call, refusal(500, 'internal'));
  render(<PermissionsPage session={signedIn('alice')} />);
  expect(await screen.findByText(text)).toBeTruthy();
  serve(new FakeApi());
  press('Retry');
  await waitFor(() => {
    expect(screen.queryByRole('alert')).toBeNull();
  });
  expect(await screen.findByRole('button', { name: 'New token' })).toBeTruthy();
  expect(await screen.findByRole('heading', { name: AGENT.label })).toBeTruthy();
  expect(await screen.findByRole('heading', { name: TOKEN.name })).toBeTruthy();
});

it('drops the secret and late answers of the account before', async () => {
  const { rerender } = await openPage();
  await createToken();
  const alice = api;
  const release = alice.hold('GET /agent-grants');
  press(`Revoke: ${AGENT.label}`);
  pressIn(screen.getByRole('dialog'), 'Revoke');
  await waitFor(() => {
    expect(alice.sent('GET /agent-grants')).toHaveLength(2);
  });

  const bob = new FakeApi();
  bob.set('GET /agent-grants', { status: 200, body: [{ ...AGENT, label: 'BOBS HELPER' }] });
  serve(bob);
  rerender(<PermissionsPage session={signedIn('bob')} />);
  expect(screen.queryByText(SECRET)).toBeNull();
  await screen.findByRole('heading', { name: 'BOBS HELPER' });
  await act(async () => {
    release();
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
  expect(screen.queryByRole('heading', { name: AGENT.label })).toBeNull();
});

it('offers the sign-in to a signed-out person and loads nothing', async () => {
  const signIn = vi.fn(() => Promise.resolve());
  const session = { ...SIGNED_OUT, signIn };
  render(<PermissionsPage session={session} />);
  expect(screen.getByRole('heading', { level: 1, name: 'Assistants and API tokens' })).toBeTruthy();
  press('Sign in with KEYCLOAK');
  expect(signIn).toHaveBeenCalledOnce();
  await Promise.resolve();
  expect(api.requests).toEqual([]);
});

it('translates the page, its dialogs and its failures', async () => {
  await openPage();
  await createToken();
  expect(untranslated(NAMES)).toEqual([]);
  api.set('PATCH /agent-grants/grant-1', refusal(400, 'unknown_permission', { permissions: [] }));
  for (const button of [
    `Change: ${AGENT.label}`,
    `Revoke: ${AGENT.label}`,
    `Reconnect: ${REVOKED_AGENT.label}`,
    'New token',
  ]) {
    press(button);
    expect(untranslated(NAMES)).toEqual([]);
    pressIn(screen.getByRole('dialog'), 'Cancel');
  }
  cleanup();
  render(<PermissionsPage session={SIGNED_OUT} />);
  expect(untranslated(NAMES)).toEqual([]);
});

it('has no serious or critical axe violation on the page and in a form', async () => {
  await openPage();
  press(`Change: ${AGENT.label}`);
  const { violations } = await axe.run(document.body, {
    rules: { 'color-contrast': { enabled: false }, region: { enabled: false } },
  });
  expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual(
    [],
  );
});
