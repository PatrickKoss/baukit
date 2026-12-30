// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import axe from 'axe-core';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import { untranslated } from '../test-untranslated';
import {
  AGENT,
  ENDED_QUESTION,
  FakeApi,
  QUESTION,
  refusal,
  TOKEN,
  type Body,
} from './test-api';

const mocks = vi.hoisted(() => ({ api: { fetch: vi.fn() } }));
vi.mock('../api', () => ({
  apiFetch: Object.assign((...request: unknown[]): unknown => mocks.api.fetch(...request), {
    accountBound: true,
  }),
}));
vi.mock('../auth', () => ({ authClient: { providerLabel: 'KEYCLOAK' } }));

import { PermissionsPage } from './permissions-page';

const SESSION = {
  authenticated: true,
  finishingSignIn: false,
  sessionUnavailable: false,
  signIn: () => Promise.resolve(),
  signInRefusal: undefined,
  user: { id: 'alice', subject: 'alice' },
};
const NAME = 'Delete an item, "BOOK"';
const APPROVE = `Approve: ${NAME}`;
const REJECT = `Reject: ${NAME}`;
const APPROVE_CALL = 'POST /pending-actions/action-1/approve';
const REJECT_CALL = 'POST /pending-actions/action-1/reject';
const DECIDED_AT = '2026-12-20T11:00:00Z';

let api: FakeApi;

const ask = (...questions: Body<'GET /pending-actions'>): void => {
  api.set('GET /pending-actions', { status: 200, body: questions });
};

beforeEach(() => {
  api = new FakeApi();
  ask(QUESTION);
  mocks.api.fetch.mockImplementation(api.fetch);
});
afterEach(cleanup);

const panel = () => within(screen.getByRole('region', { name: 'Questions for you' }));

async function openPage(): Promise<void> {
  render(<PermissionsPage session={SESSION} />);
  await screen.findByRole('heading', { name: AGENT.label });
  await screen.findByRole('heading', { name: TOKEN.name });
  await waitFor(() => {
    expect(screen.queryByText('Loading the questions…')).toBeNull();
  });
}

const press = (name: string): void => {
  fireEvent.click(screen.getByRole('button', { name }));
};
const confirm = (): void => {
  const dialog = within(screen.getByRole('dialog', { name: 'Approve this?' }));
  fireEvent.click(dialog.getByRole('button', { name: 'Approve' }));
};
const headingHasFocus = () =>
  waitFor(() => {
    expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'Questions for you' }));
  });

it('shows what is asked, by whom, and the name of the object as a quote', async () => {
  await openPage();
  expect(panel().getByRole('heading', { name: 'Delete an item' })).toBeTruthy();
  expect(panel().getByText('BOOK').tagName).toBe('BLOCKQUOTE');
  expect(panel().getByText(/^Asked by HELPER on /u)).toBeTruthy();
  expect(panel().getByText(/^Waits for your answer until /u)).toBeTruthy();
});

it('says when nobody asks', async () => {
  ask();
  await openPage();
  expect(panel().getByText('No assistant and no API token waits for an answer.')).toBeTruthy();
});

it('approves only after the person confirmed it', async () => {
  await openPage();
  press(APPROVE);
  expect(screen.getByRole('dialog').textContent).toContain(NAME);
  expect(api.sent(APPROVE_CALL)).toEqual([]);
  const done = { ...ENDED_QUESTION, state: 'done' as const, decidedAt: DECIDED_AT };
  api.set(APPROVE_CALL, { status: 200, body: done });
  ask(done);
  confirm();
  expect((await screen.findByText(`Approved: ${NAME}.`)).getAttribute('role')).toBe('status');
  expect(await panel().findByText(/^You approved it on /u)).toBeTruthy();
  expect(api.sent(APPROVE_CALL)).toHaveLength(1);
  expect(screen.queryByRole('button', { name: /^(?:Approve|Reject)/u })).toBeNull();
  await headingHasFocus();
});

it('rejects with one press', async () => {
  await openPage();
  const rejected = { ...ENDED_QUESTION, state: 'rejected' as const, decidedAt: DECIDED_AT };
  api.set(REJECT_CALL, { status: 200, body: rejected });
  ask(rejected);
  press(REJECT);
  expect(await screen.findByText(`Rejected: ${NAME}. Nothing was changed.`)).toBeTruthy();
  expect(await panel().findByText(/^You rejected it on /u)).toBeTruthy();
  expect(api.sent(REJECT_CALL)).toHaveLength(1);
  expect(api.sent(APPROVE_CALL)).toEqual([]);
});

it.each([
  ['action_decided', { state: 'done' }, /^You already approved this/u],
  ['action_decided', { state: 'rejected' }, /^You already rejected this/u],
  ['action_decided', { state: 'cancelled' }, /^This question has ended/u],
  ['action_outdated', {}, /^This changed after the question, so nothing was done/u],
])('closes the dialog when the API answers %s %j', async (code, details, text) => {
  api.set(APPROVE_CALL, refusal(409, code, details));
  await openPage();
  press(APPROVE);
  confirm();
  expect((await panel().findByRole('alert')).textContent).toMatch(text);
  expect(screen.queryByRole('dialog')).toBeNull();
  await waitFor(() => {
    expect(api.sent('GET /pending-actions')).toHaveLength(2);
  });
  await headingHasFocus();
});

it('keeps the question and the dialog when the daily limit is reached', async () => {
  api.set(APPROVE_CALL, refusal(429, 'grant_limit_reached', { resetsAt: '2100-01-02T00:00:00Z' }));
  await openPage();
  press(APPROVE);
  confirm();
  const alert = await within(screen.getByRole('dialog')).findByRole('alert');
  expect(alert.textContent).toMatch(/limit/u);
  expect(document.body.textContent).not.toContain('server detail');
  expect(panel().getByRole('button', { name: APPROVE, hidden: true })).toBeTruthy();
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
    /^reports: send$/u,
  ],
])('offers only the rejection when the object %s', async (_what, change, name, text) => {
  ask({ ...QUESTION, ...change });
  await openPage();
  expect(panel().getByText(text)).toBeTruthy();
  expect(panel().getByRole('button', { name: `Reject: ${name}` })).toBeTruthy();
  expect(panel().queryByRole('button', { name: /^Approve/u })).toBeNull();
});

it('says that an approved message was not sent', async () => {
  const refusedSend = { at: DECIDED_AT, code: 'credential_revoked' };
  ask({ ...ENDED_QUESTION, state: 'done' as const, decidedAt: DECIDED_AT, refusedSend });
  await openPage();
  expect(panel().getByText(/^It was not sent, because /u)).toBeTruthy();
  expect(document.body.textContent).not.toContain('credential_revoked');
});

it('offers a retry when the questions do not load and keeps the rest', async () => {
  api.set('GET /pending-actions', refusal(500, 'internal'));
  await openPage();
  expect(await screen.findByText('Could not load the questions for you.')).toBeTruthy();
  ask(QUESTION);
  press('Retry');
  expect(await screen.findByRole('button', { name: APPROVE })).toBeTruthy();
});

it('translates the questions, the dialog and a failure', async () => {
  const ended = { ...ENDED_QUESTION, decidedAt: DECIDED_AT };
  ask(
    QUESTION,
    { ...QUESTION, id: 'action-2', via: 'api_token', viaId: 'gone', outdated: true },
    { ...QUESTION, id: 'action-3', kind: 'report.send', target: { id: 'r' }, outdated: true },
    { ...ended, id: 'action-4', viaId: 'gone', state: 'cancelled' },
    { ...ended, id: 'action-5', state: 'rejected' },
    { ...ended, id: 'action-6', state: 'done', refusedSend: { at: DECIDED_AT, code: 'gone' } },
  );
  api.set(APPROVE_CALL, refusal(409, 'action_outdated'));
  await openPage();
  const names = [AGENT.clientId, 'old reports: read'];
  expect(untranslated(names)).toEqual([]);
  press(APPROVE);
  expect(untranslated(names)).toEqual([]);
  confirm();
  await panel().findByRole('alert');
  expect(untranslated(names)).toEqual([]);
});

it('has no serious or critical axe violation', async () => {
  await openPage();
  const { violations } = await axe.run(document.body, {
    rules: { 'color-contrast': { enabled: false }, region: { enabled: false } },
  });
  expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual(
    [],
  );
});
