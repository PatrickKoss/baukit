// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import axe from 'axe-core';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import { untranslated } from '../test-untranslated';
import { AGENT, FakeApi, PERMISSIONS, refusal, SECRET, TOKEN, type Body } from './test-api';

const mocks = vi.hoisted(() => ({ api: { fetch: vi.fn() } }));
vi.mock('../api', () => ({
  apiFetch: Object.assign((...request: unknown[]): unknown => mocks.api.fetch(...request), {
    accountBound: true,
  }),
}));
vi.mock('../auth', () => ({ authClient: { providerLabel: 'KEYCLOAK' } }));

import { PermissionsPage } from './permissions-page';

const CREATE = 'POST /api-tokens';
const PATCH = 'PATCH /agent-grants/grant-1';
const SELECTABLE = 'GET /selectable/item';
const NEEDED = 'Choose at least one item, or select "All items".';
const REFUSED = /^The server did not accept this choice/u;
const SESSION: Parameters<typeof PermissionsPage>[0]['session'] = {
  authenticated: true,
  finishingSignIn: false,
  sessionUnavailable: false,
  signIn: () => Promise.resolve(),
  signInRefusal: undefined,
  user: { id: 'alice', subject: 'alice' },
};
const TEA = { id: 'a', name: 'TEA' };
const MILK = { id: 'b', name: 'MILK' };
const COCOA = { id: 'c', name: 'COCOA' };

let api: FakeApi;

/** Answers like the API: names for `ids`, one match for a search, else two pages. */
function selectable(query: URLSearchParams): Body<'GET /selectable/item'> {
  const all = [TEA, MILK, COCOA];
  const ids = query.get('ids')?.split(',');
  const search = query.get('search');
  if (ids !== undefined) return { items: all.filter(({ id }) => ids.includes(id)) };
  if (search !== null) return { items: all.filter(({ name }) => name.includes(search)) };
  return query.has('cursor') ? { items: [COCOA] } : { items: [TEA, MILK], nextCursor: 'next' };
}

beforeEach(() => {
  api = new FakeApi();
  const permissions = PERMISSIONS.map((permission) => ({ ...permission, within: 'item' }));
  api.set('GET /permissions', { status: 200, body: { version: 1, permissions } });
  api.set(SELECTABLE, (query) => ({ status: 200, body: selectable(query) }));
  mocks.api.fetch.mockImplementation(api.fetch);
});
afterEach(cleanup);

const limitAgent = (...item: string[]): void => {
  const agent = { ...AGENT, permissions: ['items:read'], resources: { item } };
  api.set('GET /agent-grants', { status: 200, body: [agent] });
};

async function openForm(button: string) {
  render(<PermissionsPage session={SESSION} />);
  await screen.findByRole('heading', { name: TOKEN.name });
  fireEvent.click(await screen.findByRole('button', { name: button }));
  const form = within(screen.getByRole('dialog'));
  return {
    ...form,
    press: (name: string): void => {
      fireEvent.click(form.getByRole('button', { name }));
    },
    pick: (name: string): void => {
      fireEvent.click(form.getByRole('radio', { name }));
    },
    toggle: async (name: string): Promise<void> => {
      fireEvent.click(await form.findByRole('checkbox', { name }));
    },
  };
}
const openChange = () => openForm(`Change: ${AGENT.label}`);
async function openToken() {
  const form = await openForm('New token');
  fireEvent.change(form.getByLabelText('Token name'), { target: { value: TOKEN.name } });
  return form;
}

it('offers no choice while no permission can be limited', async () => {
  api.set('GET /permissions', { status: 200, body: { version: 1, permissions: PERMISSIONS } });
  const form = await openToken();
  expect(form.queryByRole('radio')).toBeNull();
  form.press('Create token');
  await screen.findByText(SECRET);
  expect(api.sent(CREATE)[0]?.body).not.toHaveProperty('resources');
  expect(api.sent(SELECTABLE)).toEqual([]);
});

it('creates a token for all items unless the person limits it', async () => {
  const form = await openToken();
  expect(form.getByRole<HTMLInputElement>('radio', { name: 'All items' }).checked).toBe(true);
  form.press('Create token');
  await screen.findByText(SECRET);
  expect(api.sent(CREATE)[0]?.body).not.toHaveProperty('resources');
});

it('does not save "Only chosen items" without an item, and says why', async () => {
  const form = await openToken();
  form.pick('Only chosen items');
  form.press('Create token');
  const search = form.getByRole('searchbox', { name: 'Search your items' });
  expect(document.activeElement).toBe(search);
  const error = form.getByText(NEEDED);
  expect(search.getAttribute('aria-describedby')?.split(' ')).toContain(error.id);
  expect(api.sent(CREATE)).toEqual([]);

  await form.toggle('TEA');
  expect(form.queryByText(NEEDED)).toBeNull();
  expect(form.queryByText(REFUSED)).toBeNull();
  form.press('Remove: TEA');
  form.press('Create token');
  expect(form.getByText(NEEDED)).toBeTruthy();
  expect(api.sent(CREATE)).toEqual([]);

  await form.toggle('TEA');
  form.press('Create token');
  await screen.findByText(SECRET);
  expect(api.sent(CREATE)[0]?.body).toMatchObject({ resources: { item: ['a'] } });
});

it('finds items by name and on the next page, and keeps what is chosen', async () => {
  const form = await openToken();
  form.pick('Only chosen items');
  await form.toggle('MILK');
  form.press('Show more');
  const cocoa = await form.findByRole('checkbox', { name: 'COCOA' });
  expect(document.activeElement).toBe(cocoa);
  expect(form.queryByRole('button', { name: 'Show more' })).toBeNull();

  const search = form.getByRole('searchbox');
  fireEvent.change(search, { target: { value: ' TEA ' } });
  await waitFor(() => {
    expect(form.queryByRole('checkbox', { name: 'COCOA' })).toBeNull();
  });
  await form.toggle('TEA');
  expect(form.getByText('2 chosen items')).toBeTruthy();
  expect(form.getByRole('button', { name: 'Remove: MILK' })).toBeTruthy();
  expect(fireEvent.keyDown(search, { key: 'Enter' })).toBe(false);

  fireEvent.change(search, { target: { value: 'COFFEE' } });
  expect(await form.findByText('Nothing matches your search.')).toBeTruthy();
});

it('shows how many items an assistant reaches, never their ids', async () => {
  limitAgent('a', 'b', 'long-id');
  render(<PermissionsPage session={SESSION} />);
  expect(await screen.findByText('3 chosen items')).toBeTruthy();
  expect(document.body.textContent).not.toContain('long-id');
});

it('names the chosen items, also one that is gone, and sends only a changed choice', async () => {
  limitAgent('a', 'gone');
  const form = await openChange();
  expect(await form.findByRole('button', { name: 'Remove: TEA' })).toBeTruthy();
  form.press('Remove: No longer exists');
  expect(document.activeElement).toBe(form.getByText('1 chosen item'));
  form.press('Save');
  await screen.findByText(`The permissions of ${AGENT.label} are saved.`);
  expect(api.sent(PATCH)[0]?.body).toMatchObject({ resources: { item: ['a'] } });
});

it('opens an assistant to all items with null, and leaves an unchanged choice out', async () => {
  limitAgent('a');
  const form = await openChange();
  fireEvent.change(form.getByLabelText('Your name for this assistant'), {
    target: { value: 'PHONE' },
  });
  form.press('Save');
  await screen.findByText(`The permissions of ${AGENT.label} are saved.`);
  expect(api.sent(PATCH)[0]?.body).not.toHaveProperty('resources');
  cleanup();

  const again = await openChange();
  again.pick('All items');
  again.press('Save');
  await screen.findByText(`The permissions of ${AGENT.label} are saved.`);
  expect(api.sent(PATCH)[1]?.body).toMatchObject({ resources: null });
});

it('does not call an item gone when its name could not be loaded', async () => {
  limitAgent('a');
  api.set(SELECTABLE, refusal(500, 'internal'));
  const form = await openChange();
  expect(await form.findByText('Name not loaded')).toBeTruthy();
  expect(form.queryByText('No longer exists')).toBeNull();
  expect(await form.findByText('Could not load the list.')).toBeTruthy();
  api.set(SELECTABLE, (query) => ({ status: 200, body: selectable(query) }));
  for (const retry of form.getAllByRole('button', { name: 'Retry' })) fireEvent.click(retry);
  expect(await form.findByRole('button', { name: 'Remove: TEA' })).toBeTruthy();
  expect(await form.findByRole('checkbox', { name: 'MILK' })).toBeTruthy();
});

it('says when the server refuses the choice', async () => {
  limitAgent('a');
  api.set(PATCH, refusal(400, 'invalid_resources'));
  const form = await openChange();
  await form.toggle('MILK');
  form.press('Save');
  expect(await form.findByText(REFUSED)).toBeTruthy();
});

it('stops at 100 items', async () => {
  limitAgent(...Array.from({ length: 100 }, (_, at) => `id-${String(at)}`));
  const form = await openChange();
  expect(form.getByText('You can choose at most 100. Remove one to choose another.')).toBeTruthy();
  const tea = await form.findByRole<HTMLInputElement>('checkbox', { name: 'TEA' });
  expect(tea.disabled).toBe(true);
});

const limitReadOnly = (): void => {
  const permissions = PERMISSIONS.map((permission) =>
    permission.action === 'read' ? { ...permission, within: 'item' } : permission,
  );
  api.set('GET /permissions', { status: 200, body: { version: 1, permissions } });
};

it('marks the permissions that a choice closes, and does not send them', async () => {
  limitReadOnly();
  const form = await openToken();
  await form.toggle('Delete items');
  expect(form.queryByText('Not available with chosen objects')).toBeNull();
  form.pick('Only chosen items');
  await form.toggle('TEA');
  expect(
    form.getByRole('checkbox', { name: 'Delete items Not available with chosen objects' }),
  ).toBeTruthy();
  expect(form.getByText(/so not saved: Delete items\.$/u)).toBeTruthy();
  form.press('Create token');
  await screen.findByText(SECRET);
  expect(api.sent(CREATE)[0]?.body).toMatchObject({
    permissions: ['items:read'],
    resources: { item: ['a'] },
  });
});

it('says that a choice goes away with its last permission, and that all items open', async () => {
  limitReadOnly();
  limitAgent('a');
  const form = await openChange();
  await form.toggle('See your items');
  const lost = 'No permission uses your choice any more, so it goes away: 1 chosen item.';
  expect(form.getByText(lost)).toBeTruthy();
  expect(form.queryByRole('radio', { name: 'Only chosen items' })).toBeNull();

  await form.toggle('Delete items');
  const opened = `${lost} The remaining permissions then cover everything.`;
  expect(form.getByText(opened).getAttribute('role')).toBe('status');
  form.press('Save');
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
  const form = await openChange();
  const newer =
    'A limit from a newer version of this app also applies, and you cannot change it here.';
  expect(form.getByText(newer).textContent).not.toMatch(/note/u);
  expect(form.queryByRole('radio', { name: 'Only chosen items' })).toBeNull();
  fireEvent.change(form.getByLabelText('Your name for this assistant'), {
    target: { value: 'PHONE' },
  });
  form.press('Save');
  expect(await form.findByText(/^The server did not accept these values/u)).toBeTruthy();
  const body = api.sent(PATCH)[0]?.body;
  expect(body).toMatchObject({ label: 'PHONE', permissions: ['notes:read'] });
  expect(body).not.toHaveProperty('resources');
});

it('brings the choice back with the permission', async () => {
  limitAgent('a');
  const form = await openChange();
  await form.toggle('See your items');
  await form.toggle('See your items');
  expect(form.getByText('1 chosen item')).toBeTruthy();
  expect(form.queryByText(/goes away/u)).toBeNull();
});

it('is translated, accessible and keeps the names out of the storage', async () => {
  limitAgent('a', 'gone');
  const form = await openChange();
  await form.findByRole('button', { name: 'Remove: TEA' });
  await form.findByRole('checkbox', { name: 'MILK' });
  expect(untranslated([`Client ID: ${AGENT.clientId}`])).toEqual([]);
  const { violations } = await axe.run(document.body, {
    rules: { 'color-contrast': { enabled: false }, region: { enabled: false } },
  });
  expect(violations).toEqual([]);
  const stored = JSON.stringify([Object.entries(localStorage), Object.entries(sessionStorage)]);
  expect(stored).not.toMatch(/TEA|MILK/u);
});
