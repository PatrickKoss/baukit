// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import axe from 'axe-core';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import { AGENT, FakeApi, refusal, TOKEN } from '../permissions/test-api';
import { untranslated } from '../test-untranslated';
import { answerFeed, apiWithFeed, FEED, feedEntry, foreignEntry } from './test-feed';

const mocks = vi.hoisted(() => ({ api: { fetch: vi.fn() } }));
vi.mock('../api', () => ({
  apiFetch: Object.assign((...request: unknown[]): unknown => mocks.api.fetch(...request), {
    accountBound: true,
  }),
}));
vi.mock('../auth', () => ({ authClient: { providerLabel: 'KEYCLOAK' } }));

import { ActivityPage } from './activity-page';

type Session = Parameters<typeof ActivityPage>[0]['session'];

const signedIn = (id: string): Session => ({
  authenticated: true,
  finishingSignIn: false,
  sessionUnavailable: false,
  signIn: () => Promise.resolve(),
  signInRefusal: undefined,
  user: { id, subject: id },
});

let api: FakeApi;

function serve(next: FakeApi): void {
  api = next;
  mocks.api.fetch.mockImplementation(next.fetch);
}

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  window.history.replaceState(null, '', '/settings/activity');
  serve(apiWithFeed([feedEntry('FIRST')]));
});
afterEach(cleanup);

const open = () => render(<ActivityPage session={signedIn('alice')} />);
const entries = (): readonly string[] =>
  screen.getAllByRole('listitem').map((item) => item.textContent);
const press = (name: string): void => {
  fireEvent.click(screen.getByRole('button', { name }));
};
const fill = (label: string, value: string): void => {
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
};
const queries = (): readonly URLSearchParams[] => api.sent(FEED).map(({ query }) => query);
const lastQuery = (): URLSearchParams => queries().at(-1) ?? new URLSearchParams();

/** Opens the page with the names of the tokens and assistants loaded. */
async function openWithNames() {
  const view = open();
  await screen.findByRole('option', { name: TOKEN.name });
  await screen.findAllByRole('listitem');
  return view;
}

it('shows the newest entries first under their days, each as one text with its time', async () => {
  serve(
    apiWithFeed([
      feedEntry('LIST', 0, { count: 3, action: 'item.deleted' }),
      feedEntry('NOTE', 0, { via: { kind: 'api_token', id: TOKEN.id, label: TOKEN.name } }),
      feedEntry('PLAN', 1, { outcome: 'denied', via: { kind: 'oauth_client', id: 'gone' } }),
    ]),
  );
  open();
  const today = await screen.findByRole('region', { name: 'Today' });
  const [deleted, created] = within(today).getAllByRole('listitem');
  expect(deleted?.textContent).toMatch(/^Item deleted, "LIST", 3 times\. At 12:00\sPM by you\.$/u);
  expect(created?.textContent).toMatch(
    /^Item created, "NOTE"\. At 12:00\sPM by you with the API token BACKUP\.$/u,
  );
  const yesterday = within(screen.getByRole('region', { name: 'Yesterday' }));
  expect(yesterday.getByRole('listitem').textContent).toMatch(
    /^Item created, "PLAN", refused\. At 12:00\sPM by a deleted assistant\.$/u,
  );
});

it.each([
  [{ action: 'reports.renamed', target: undefined }, /^Other action\. .* by you\.$/u],
  [{ via: { kind: 'api_token', id: 'gone' } }, / by a deleted token\.$/u],
  [{ actor: { kind: 'support' }, via: undefined }, / by Support\.$/u],
  [{ actor: { kind: 'robot' }, via: undefined }, / by an unknown source\.$/u],
])('names what it does not know: %j', async (fields, text) => {
  serve(apiWithFeed([foreignEntry('FIRST', fields)]));
  open();
  expect((await screen.findByRole('listitem')).textContent).toMatch(text);
});

it('says that an account without entries has none yet', async () => {
  serve(apiWithFeed([]));
  open();
  expect(
    await screen.findByText('Nothing here yet. Changes appear here from now on.'),
  ).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Reset filters' })).toBeNull();
});

it('adds older entries and moves the focus to the first of them', async () => {
  serve(apiWithFeed([feedEntry('FIRST')], 'older'));
  open();
  await screen.findByRole('listitem');
  answerFeed(api, [feedEntry('SECOND', 0), feedEntry('THIRD', 1)]);
  press('More entries');
  await waitFor(() => {
    expect(document.activeElement?.textContent).toMatch(/^Item created, "SECOND"/u);
  });
  expect(entries().map((text) => /"(\w+)"/u.exec(text)?.[1])).toEqual(['FIRST', 'SECOND', 'THIRD']);
  expect(lastQuery().get('cursor')).toBe('older');
});

it('moves the focus to the end when there are no older entries', async () => {
  serve(apiWithFeed([feedEntry('FIRST')], 'older'));
  open();
  await screen.findByRole('listitem');
  answerFeed(api, []);
  press('More entries');
  await waitFor(() => {
    expect(document.activeElement?.textContent).toBe(
      'That is everything. Entries are kept for 400 days.',
    );
  });
  expect(screen.queryByRole('button', { name: 'More entries' })).toBeNull();
});

it('keeps the entries and the focus when older ones fail, and tries the same page again', async () => {
  serve(apiWithFeed([feedEntry('FIRST')], 'older'));
  open();
  await screen.findByRole('listitem');
  api.set(FEED, refusal(500, 'internal'));
  const button = screen.getByRole('button', { name: 'More entries' });
  button.focus();
  press('More entries');
  expect((await screen.findByRole('alert')).textContent).toBe('Could not load the entries.');
  expect(entries()).toHaveLength(1);
  expect(document.activeElement).toBe(button);

  answerFeed(api, [feedEntry('SECOND', 1)]);
  press('Retry');
  await waitFor(() => {
    expect(entries()).toHaveLength(2);
  });
  expect(lastQuery().get('cursor')).toBe('older');
  expect(screen.queryByRole('alert')).toBeNull();
});

it('sends one request for two presses', async () => {
  serve(apiWithFeed([feedEntry('FIRST')], 'older'));
  open();
  await screen.findByRole('listitem');
  const before = queries().length;
  answerFeed(api, [feedEntry('SECOND')], 'oldest');
  const release = api.hold(FEED);
  press('More entries');
  press('More entries');
  expect(await screen.findByText('Loading more entries…')).toBeTruthy();
  release();
  await waitFor(() => {
    expect(screen.queryByText('Loading more entries…')).toBeNull();
  });
  expect(queries()).toHaveLength(before + 1);
});

it('offers a retry when nothing could be loaded', async () => {
  serve(new FakeApi());
  open();
  expect(
    await screen.findByText('The server did not answer. Check your connection, then try again.'),
  ).toBeTruthy();
  serve(apiWithFeed([feedEntry('FIRST')]));
  press('Retry');
  expect(await screen.findByRole('listitem')).toBeTruthy();
});

it('asks for a period, a kind and who did it', async () => {
  await openWithNames();
  fill('Kind of action', 'access');
  fill('Done by', 'session');
  fill('Period', '7');
  await waitFor(() => {
    expect(lastQuery().getAll('action').sort()).toEqual([
      'account.login',
      'role.granted',
      'role.revoked',
    ]);
    expect(lastQuery().get('via')).toBe('session');
    const days =
      (Date.parse(lastQuery().get('to') ?? '') - Date.parse(lastQuery().get('from') ?? '')) /
      86_400_000;
    expect(Math.round(days)).toBe(7);
  });
  fill('Done by', AGENT.id);
  await waitFor(() => {
    expect(lastQuery().get('viaId')).toBe(AGENT.id);
  });
});

it.each([
  ['deleted', 'Kind of action: Item deleted', { action: ['item.deleted'], viaId: null }],
  ['back', 'Done by: BACKUP', { action: [], viaId: TOKEN.id }],
])('reads the text %s in the browser and says how', async (text, said, expected) => {
  await openWithNames();
  fill('Search', text);
  expect((await screen.findByText(said)).getAttribute('role')).toBe('status');
  await waitFor(() => {
    const query = lastQuery();
    expect({ action: query.getAll('action'), viaId: query.get('viaId') }).toEqual(expected);
  });
  expect(queries().flatMap((query) => [...query.values()])).not.toContain(text);
  const kept = [Object.entries(localStorage), Object.entries(sessionStorage), window.location.href];
  expect(JSON.stringify(kept)).not.toMatch(new RegExp(`${text}|FIRST`, 'u'));
});

it('asks for a choice when several names match', async () => {
  api.set('GET /api-tokens', { status: 200, body: [TOKEN, { ...TOKEN, id: 't2', name: 'BACK' }] });
  await openWithNames();
  fill('Search', 'back');
  expect(await screen.findByText(/^Several names match: BACKUP, BACK\./u)).toBeTruthy();
});

it('says that nothing matches and resets the filters', async () => {
  await openWithNames();
  const before = queries().length;
  fill('Search', 'no such thing');
  expect(await screen.findByText('No entries for these filters')).toBeTruthy();
  expect(queries()).toHaveLength(before);
  press('Reset filters');
  expect(await screen.findByRole('listitem')).toBeTruthy();
  expect(screen.getByLabelText<HTMLInputElement>('Search').value).toBe('');
  expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'Entries' }));

  answerFeed(api, []);
  fill('Kind of action', 'data');
  expect(await screen.findByText('No entries for these filters')).toBeTruthy();
});

it('still shows the entries when the names cannot be loaded', async () => {
  api.set('GET /agent-grants', refusal(500, 'internal'));
  open();
  expect(await screen.findByRole('listitem')).toBeTruthy();
  expect((await screen.findByRole('alert')).textContent).toMatch(/you cannot search for them/u);
});

it('shows a second account nothing of the first and drops its late answer', async () => {
  serve(apiWithFeed([feedEntry('ALICES')], 'older'));
  const { rerender } = await openWithNames();
  const release = api.hold(FEED);
  answerFeed(api, [feedEntry('ALICES OLDER', 1)]);
  fill('Kind of action', 'items');
  fill('Kind of action', 'all');
  await waitFor(() => {
    expect(queries().length).toBeGreaterThan(1);
  });

  serve(apiWithFeed([feedEntry('BOBS')]));
  rerender(<ActivityPage session={signedIn('bob')} />);
  expect(document.body.textContent).not.toContain('ALICES');
  expect((await screen.findByRole('listitem')).textContent).toContain('BOBS');
  await act(async () => {
    release();
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
  expect(document.body.textContent).not.toContain('ALICES');
});

it('offers the sign-in to a signed-out person and loads nothing', async () => {
  const session = { ...signedIn(''), authenticated: false, user: undefined };
  render(<ActivityPage session={session} />);
  expect(screen.getByText('Sign in to see what happened in your account.')).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Sign in with KEYCLOAK' })).toBeTruthy();
  await Promise.resolve();
  expect(api.requests).toEqual([]);
});

it('says what the person answered to an agent that asked first', async () => {
  const answered = (answer: 'approved' | 'rejected') => ({
    decision: { answer, pendingActionId: 'action-1' },
  });
  serve(
    apiWithFeed([
      feedEntry('YES', 0, answered('approved')),
      feedEntry('NO', 0, { ...answered('rejected'), outcome: 'denied' }),
    ]),
  );
  render(<ActivityPage session={signedIn('alice')} />);
  expect(await screen.findByText(/YES.*approved by you/u)).toBeTruthy();
  const rejected = screen.getByText(/NO.*rejected by you/u);
  expect(rejected.textContent).not.toContain('refused');
});

it('translates the page', async () => {
  serve(
    apiWithFeed(
      [
        feedEntry('A', 0, { action: 'reports.renamed', outcome: 'denied', count: 2 }),
        feedEntry('B', 40, { via: { kind: 'api_token', id: 'gone' } }),
        feedEntry('C', 0, { decision: { answer: 'approved', pendingActionId: 'action-1' } }),
        feedEntry('D', 0, { decision: { answer: 'rejected', pendingActionId: 'action-2' } }),
      ],
      'older',
    ),
  );
  await openWithNames();
  expect(untranslated(['Filter'])).toEqual([]);
  answerFeed(api, []);
  fill('Kind of action', 'data');
  await screen.findByText('No entries for these filters');
  expect(untranslated(['Filter'])).toEqual([]);
});

it('has no serious or critical axe violation', async () => {
  await openWithNames();
  const { violations } = await axe.run(document.body, {
    rules: { 'color-contrast': { enabled: false }, region: { enabled: false } },
  });
  expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual(
    [],
  );
});
