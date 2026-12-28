import { OidcError as BrowserOidcError } from '@baukit/auth-web';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import {
  isTerminalRefreshError,
  OidcError,
  safeAuthErrorMessage,
  scheduleTokenRenewal,
} from './index.js';
import { transientRefreshError } from './oidc-support.js';
import {
  ServerProfileConfirmation,
  ServerProfileSession,
  type ConfirmedProfile,
  type ServerProfileState,
} from './server-profile.js';

const SAVED = { id: 'profile-1', subject: 'subject-1' };
const refused = () => new BrowserOidcError('refresh_failed');
const outage = () => new BrowserOidcError('refresh_failed', { retryable: true, status: 503 });

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

it('shows the message of an error of the browser client', () => {
  expect(safeAuthErrorMessage(new BrowserOidcError('logout_failed'))).toBe('Sign-out failed.');
  expect(safeAuthErrorMessage(refused())).toBe('OIDC token refresh failed.');
});

it('tells a refusal of the browser client from an outage', () => {
  expect(isTerminalRefreshError(refused())).toBe(true);
  expect(isTerminalRefreshError(outage())).toBe(false);
  const error = outage();
  expect(transientRefreshError(error)).toBe(error);
  expect(transientRefreshError(new BrowserOidcError('discovery_failed', { status: 502 }))).toEqual(
    new OidcError('refresh_failed', { retryable: true, status: 502 }),
  );
});

it('stops the renewal when the browser client refuses', async () => {
  const renew = vi.fn(() => Promise.reject(refused()));
  scheduleTokenRenewal({ issuedAt: 0, expiresAt: Date.now(), renew, random: () => 1 });
  await vi.advanceTimersByTimeAsync(300_000);
  expect(renew).toHaveBeenCalledOnce();
});

it('opens the confirmed profile while the browser client cannot renew', async () => {
  const values = new Map<string, string>();
  const confirmation = new ServerProfileConfirmation(
    {
      get: (key) => Promise.resolve(values.get(key) ?? null),
      set: (key, value) => Promise.resolve(void values.set(key, value)),
      delete: (key) => Promise.resolve(void values.delete(key)),
    },
    'confirmation',
  );
  await confirmation.remember(SAVED);
  const states: ServerProfileState<ConfirmedProfile>[] = [];
  const session = new ServerProfileSession({
    subject: SAVED.subject,
    read: () => Promise.reject(outage()),
    confirmation,
    subjectMismatch: () => new Error('mismatch'),
    onChange: (state) => states.push(state),
  });
  session.ask(vi.fn());
  await vi.advanceTimersByTimeAsync(0);
  expect(states.at(-1)?.profileId).toBe(SAVED.id);
  session.stop();
});
