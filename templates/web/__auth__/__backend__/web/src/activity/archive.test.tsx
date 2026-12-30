// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import axe from 'axe-core';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import { refusal, type FakeApi } from '../permissions/test-api';
import { untranslated } from '../test-untranslated';
import { apiWithFeed, feedEntry } from './test-feed';

const mocks = vi.hoisted(() => ({ api: { fetch: vi.fn() } }));
vi.mock('../api', () => ({
  apiFetch: Object.assign((...request: unknown[]): unknown => mocks.api.fetch(...request), {
    accountBound: true,
  }),
}));
vi.mock('../auth', () => ({ authClient: { providerLabel: 'KEYCLOAK' } }));
vi.mock('./options', () => ({ ACTIVITY_PAGE: { archive: true } }));

import { ActivityPage } from './activity-page';

type Session = Parameters<typeof ActivityPage>[0]['session'];

const LIST = 'GET /me/activity/archive-requests';
const ASK = 'POST /me/activity/archive-requests';
const RESULT = 'GET /me/activity/archive-requests/request-1/result';
const DAY_MS = 86_400_000;
const signIn = vi.fn<Session['signIn']>(() => Promise.resolve());

const signedIn = (id: string): Session => ({
  authenticated: true,
  finishingSignIn: false,
  sessionUnavailable: false,
  signIn,
  signInRefusal: undefined,
  user: { id, subject: id },
});

const startOf = (day: string): string => new Date(`${day}T00:00:00`).toISOString();
const request = (state: string, change: Readonly<Record<string, unknown>> = {}) => ({
  id: 'request-1',
  from: startOf('2026-01-01'),
  to: startOf('2026-02-01'),
  createdAt: new Date().toISOString(),
  state,
  ...(state === 'ready' ? { expiresAt: new Date(Date.now() + 7 * DAY_MS).toISOString() } : {}),
  ...change,
});

let api: FakeApi;

function serve(next: FakeApi): void {
  api = next;
  mocks.api.fetch.mockImplementation(next.fetch);
}

function listRequests(...items: readonly unknown[]): void {
  api.setUnlisted(LIST, { status: 200, body: { items } });
}

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  signIn.mockClear();
  window.history.replaceState(null, '', '/settings/activity');
  serve(apiWithFeed([feedEntry('FIRST')]));
  listRequests();
});
afterEach(() => {
  vi.useRealTimers();
  cleanup();
});

const open = () => render(<ActivityPage session={signedIn('alice')} />);
const archive = () => within(screen.getByRole('region', { name: 'Older entries' }));
const press = (name: RegExp | string): void => {
  fireEvent.click(archive().getByRole('button', { name }));
};
const fill = (label: string, value: string): void => {
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
};

async function ask(): Promise<void> {
  fill('First day', '2026-01-01');
  fill('Last day', '2026-01-31');
  press('Ask for the entries');
  await waitFor(() => {
    expect(archive().queryByText('Sending the request…')).toBeNull();
  });
}

async function openResult(...items: readonly unknown[]) {
  listRequests(request('ready'));
  api.setUnlisted(RESULT, { status: 200, body: { items, nextCursor: null } });
  const view = open();
  await archive().findByText(/^Ready until/u);
  press(/^Show the entries/u);
  return view;
}

it('says at the end of the feed that older entries are archived', async () => {
  open();
  fireEvent.click(await screen.findByRole('button', { name: 'More entries' }));
  expect(
    await screen.findByText('Older entries are archived. You can ask for them below.'),
  ).toBeTruthy();
});

it('offers the archive although the account has no entry in the feed', async () => {
  serve(apiWithFeed([]));
  listRequests();
  open();
  await screen.findByText(/^Nothing here yet/u);
  expect(archive().getByRole('button', { name: 'Ask for the entries' })).toBeTruthy();
});

it('asks for whole days and shows the request as queued', async () => {
  open();
  api.setUnlisted(ASK, { status: 202, body: request('queued') });
  listRequests(request('queued'));
  await ask();
  expect(api.sent(ASK).map(({ body }) => body)).toEqual([
    { from: startOf('2026-01-01'), to: startOf('2026-02-01') },
  ]);
  expect(await archive().findByText('January 1, 2026 to January 31, 2026')).toBeTruthy();
  expect(archive().getByText(/^The entries are being prepared/u)).toBeTruthy();
  expect(archive().getByText(/^The request is sent/u)).toBeTruthy();
});

it.each([
  ['', '2026-01-31', 'First day', /^Enter a day that exists/u],
  ['2026-02-01', '2026-01-31', 'Last day', 'The last day must not be before the first day.'],
  ['2024-01-01', '2026-01-31', 'Last day', 'Choose 400 days at most.'],
])('refuses %s to %s and moves the focus there', async (from, to, label, problem) => {
  open();
  fill('First day', from);
  fill('Last day', to);
  press('Ask for the entries');
  expect(await archive().findByText(problem)).toBeTruthy();
  expect(document.activeElement).toBe(screen.getByLabelText(label));
  expect(api.sent(ASK)).toEqual([]);
});

it('offers a new sign-in and hands over only the period', async () => {
  open();
  api.setUnlisted(ASK, refusal(403, 'recent_sign_in_required'));
  await ask();
  expect((await archive().findByRole('alert')).textContent).toMatch(/last 15 minutes/u);
  press('Sign in again');
  expect(signIn).toHaveBeenCalledWith({
    freshLogin: true,
    returnTo: '/settings/activity?from=2026-01-01&to=2026-01-31',
  });
});

it('brings the period back after the sign-in and takes it out of the address', async () => {
  window.history.replaceState(null, '', '/settings/activity?from=2026-01-01&to=2026-01-31');
  open();
  await waitFor(() => {
    expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'Older entries' }));
  });
  expect(screen.getByLabelText<HTMLInputElement>('First day').value).toBe('2026-01-01');
  expect(screen.getByLabelText<HTMLInputElement>('Last day').value).toBe('2026-01-31');
  expect(window.location.search).toBe('');
});

it('says from when a new request is possible and sends none before', async () => {
  open();
  const wait = String((3 * DAY_MS) / 1000);
  api.setUnlisted(ASK, {
    ...refusal(429, 'activity_request_limit'),
    headers: { 'retry-after': wait },
  });
  await ask();
  const day = new Intl.DateTimeFormat('en', { dateStyle: 'long' }).format(Date.now() + 3 * DAY_MS);
  expect((await archive().findByRole('alert')).textContent).toContain(`again from ${day}`);
  press('Ask for the entries');
  press('Ask for the entries');
  expect(archive().getByRole('alert').textContent).toContain(`again from ${day}`);
  expect(api.sent(ASK)).toHaveLength(1);
});

it('shows the request of another tab when the server refuses a second one', async () => {
  open();
  await waitFor(() => {
    expect(api.sent(LIST)).toHaveLength(1);
  });
  api.setUnlisted(ASK, refusal(409, 'activity_request_open'));
  listRequests(request('queued'));
  await ask();
  expect((await archive().findByRole('alert')).textContent).toMatch(/^You already have a request/u);
  expect(await archive().findByText(/^The entries are being prepared/u)).toBeTruthy();
});

it('loads the list again when the person comes back to the tab', async () => {
  listRequests(request('queued'));
  open();
  await archive().findByText(/^The entries are being prepared/u);
  listRequests(request('ready'));
  fireEvent(document, new Event('visibilitychange'));
  expect(await archive().findByText(/^Ready until/u)).toBeTruthy();
});

it('shows the result by itself once the queued request is ready', async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  listRequests(request('queued'));
  open();
  await archive().findByText(/^The entries are being prepared/u);
  listRequests(request('ready'));
  await act(() => vi.advanceTimersByTimeAsync(31_000));
  expect(await archive().findByText(/^Ready until/u)).toBeTruthy();
});

it.each([
  ['failed', /^The entries could not be prepared/u],
  ['expired', /^The result is deleted/u],
  ['paused', /^This version of the app does not know the state/u],
])('shows a request that is %s without a button', async (state, text) => {
  listRequests(request(state), request('ready', { id: 'request-2' }));
  open();
  expect(await archive().findByText(text)).toBeTruthy();
  expect(archive().getAllByRole('button', { name: /^Show the entries/u })).toHaveLength(1);
});

it('shows the pages of a result under their days and moves the focus to the next entries', async () => {
  listRequests(request('ready'));
  api.setUnlisted(RESULT, {
    status: 200,
    bodyFor: (query) =>
      query.get('cursor') === null
        ? { items: [feedEntry('OLD', 100)], nextCursor: 'next' }
        : { items: [feedEntry('OLDER', 101)], nextCursor: null },
  });
  open();
  await archive().findByText(/^Ready until/u);
  press('Show the entries: January 1, 2026 to January 31, 2026');
  expect(await archive().findByText(/"OLD"/u)).toBeTruthy();
  press('More entries');
  await waitFor(() => {
    expect(document.activeElement?.textContent).toMatch(/^Item created, "OLDER"/u);
  });
  expect(archive().getByText('These are all entries of this period.')).toBeTruthy();
  press(/^Hide the entries/u);
  expect(archive().queryByText(/"OLD"/u)).toBeNull();
});

it('says that a period has no entries', async () => {
  await openResult();
  expect(await archive().findByText('There are no entries in this period.')).toBeTruthy();
});

it('takes the entries away when the result expires while it is open', async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  await openResult(feedEntry('OLD', 100));
  await archive().findByText(/"OLD"/u);
  listRequests(request('expired'));
  await act(() => vi.advanceTimersByTimeAsync(7 * DAY_MS + 60_000));
  expect(await archive().findByText(/^The result is deleted/u)).toBeTruthy();
  expect(archive().queryByText(/"OLD"/u)).toBeNull();
});

it('says that a result is gone when the server no longer has it', async () => {
  await openResult(feedEntry('OLD', 100));
  await archive().findByText(/"OLD"/u);
  press(/^Hide the entries/u);
  api.setUnlisted(RESULT, refusal(404, 'not_found'));
  press(/^Show the entries/u);
  expect((await archive().findByRole('alert')).textContent).toMatch(/^This result is deleted/u);
  expect(archive().queryByText(/"OLD"/u)).toBeNull();
});

it('keeps an open result when the filters of the feed change', async () => {
  await openResult(feedEntry('OLD', 100));
  await archive().findByText(/"OLD"/u);
  fill('Kind of action', 'access');
  await waitFor(() => {
    expect(screen.queryByText(/"FIRST"/u)).toBeNull();
  });
  expect(archive().getByText(/"OLD"/u)).toBeTruthy();
});

it('shows a second account nothing of the first and stores no entry', async () => {
  const { rerender } = await openResult(feedEntry('ALICES', 100));
  await archive().findByText(/"ALICES"/u);
  const kept = [Object.entries(localStorage), Object.entries(sessionStorage), window.location.href];
  expect(JSON.stringify(kept)).not.toMatch(/ALICES|2026-01/u);
  serve(apiWithFeed([]));
  listRequests();
  rerender(<ActivityPage session={signedIn('bob')} />);
  await screen.findByText(/^Nothing here yet/u);
  expect(document.body.textContent).not.toMatch(/ALICES|Ready until/u);
});

it('offers a retry when the requests could not be loaded', async () => {
  api.setUnlisted(LIST, refusal(500, 'internal'));
  open();
  await archive().findByText('Could not load the entries.');
  listRequests(request('failed'));
  press('Retry');
  expect(await archive().findByText(/^The entries could not be prepared/u)).toBeTruthy();
});

it('translates the archive and has no serious or critical axe violation', async () => {
  listRequests(
    request('ready'),
    ...['queued', 'failed', 'expired', 'paused'].map((state) => request(state, { id: state })),
  );
  api.setUnlisted(RESULT, {
    status: 200,
    body: { items: [feedEntry('OLD', 100)], nextCursor: null },
  });
  api.setUnlisted(ASK, refusal(403, 'recent_sign_in_required'));
  open();
  await archive().findByText(/^Ready until/u);
  press(/^Show the entries/u);
  await archive().findByText(/"OLD"/u);
  await ask();
  await archive().findByRole('alert');
  const { violations } = await axe.run(document.body, {
    rules: { 'color-contrast': { enabled: false }, region: { enabled: false } },
  });
  expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual(
    [],
  );
  expect(untranslated(['Filter'])).toEqual([]);
});
