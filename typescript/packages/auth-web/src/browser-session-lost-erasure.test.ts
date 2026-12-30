import { unverifiedTokenAccount } from '@baukit/api-runtime';
import { fakeAccessToken } from '@baukit/api-runtime/testing';
import { describe, expect, it } from 'vitest';

import { BrowserSessionClient, type SessionExpiredEvent } from './index.js';
import { jsonResponse, problem, type Browser } from './test-support/browser-session.js';
import {
  CONFIG,
  LIFETIME_MS,
  sessionCalls,
  setup,
  signIn,
  storageEntries,
} from './test-support/session-backend.js';

const { issuer: ISSUER } = CONFIG;
const TOKEN_ACCOUNT_KEY = 'product:token-account';

const token = (subject: string, issuedAt: number): string =>
  fakeAccessToken({ iss: ISSUER, sub: subject, iat: issuedAt, sid: `session-of-${subject}` });

const account = (subject: string, issuedAt: number) =>
  unverifiedTokenAccount(token(subject, issuedAt));

function issue(browser: Browser, subject: string, issuedAt: number) {
  return () =>
    jsonResponse({
      accessToken: token(subject, issuedAt),
      expiresAt: browser.now() + LIFETIME_MS,
      subject,
    });
}

async function signedIn(subject = 'account-a') {
  const { browser, server } = setup();
  server.exchange = issue(browser, subject, 100);
  await signIn(browser.tab());
  const restart = () => {
    const client = new BrowserSessionClient(CONFIG, browser.tab().environment);
    const events: SessionExpiredEvent[] = [];
    client.onSessionExpired((event) => events.push(event));
    return { client, events };
  };
  return { browser, server, restart };
}

function erasedEvent(erased: object) {
  return { type: 'session-expired', reason: 'profile_erased', erased };
}

describe('an erasure whose answer never reached this browser', () => {
  it('names the account at the next start and deletes the cookie', async () => {
    const { browser, server, restart } = await signedIn();
    const { client, events } = restart();
    server.refresh = () => problem(401, 'profile_erased');

    await expect(client.restore()).resolves.toBe(false);

    expect(events).toEqual([erasedEvent({ account: account('account-a', 100) })]);
    expect(client.hasSession()).toBe(false);
    expect(browser.localStorage.getItem(TOKEN_ACCOUNT_KEY)).toBeNull();
    await expect.poll(() => sessionCalls(server, 'logout')).toHaveLength(1);
  });

  it('names the newest token that this browser got', async () => {
    const { browser, server, restart } = await signedIn();
    server.refresh = issue(browser, 'account-a', 200);
    await restart().client.restore();
    const { client, events } = restart();
    server.refresh = () => problem(401, 'profile_erased');

    await client.restore();

    expect(events).toEqual([erasedEvent({ account: account('account-a', 200) })]);
  });

  it('tells the other tabs whose data has to go', async () => {
    const { server, restart } = await signedIn();
    const first = restart();
    const second = restart();
    server.refresh = () => problem(401, 'profile_erased');

    await first.client.restore();
    await Promise.resolve();

    expect(second.events).toEqual([erasedEvent({ account: account('account-a', 100) })]);
  });

  it('is told also when the refresh started for a message of an older tab', async () => {
    const { browser, server, restart } = await signedIn();
    const { events } = restart();
    server.refresh = () => problem(401, 'profile_erased');

    browser.hub.open('product:session').postMessage({ type: 'signed-out', cause: 'cleared' });

    await expect.poll(() => events).toEqual([erasedEvent({ account: account('account-a', 100) })]);
  });
});

describe('an answer that must not delete the data of somebody else', () => {
  it.each([
    ['another code', () => problem(401, 'session_expired')],
    ['no JSON', () => new Response('profile_erased', { status: 401 })],
    ['a code that is no text', () => jsonResponse({ code: ['profile_erased'] }, 401)],
  ])('is an ordinary end with %s', async (_name, refuse) => {
    const { server, restart } = await signedIn();
    const { client, events } = restart();
    server.refresh = refuse;

    await client.restore();

    expect(events).toEqual([{ type: 'session-expired', reason: 'refresh_rejected' }]);
    expect(sessionCalls(server, 'logout')).toHaveLength(0);
  });

  it('keeps the session when the code comes without a 401', async () => {
    const { server, restart } = await signedIn();
    const { client, events } = restart();
    server.refresh = () => problem(503, 'profile_erased');

    await expect(client.restore()).rejects.toMatchObject({ retryable: true });

    expect(events).toEqual([]);
    expect(client.hasSession()).toBe(true);
  });

  it('names nobody when a token of the next account arrived during the request', async () => {
    const { browser, server, restart } = await signedIn();
    const { client, events } = restart();
    server.refresh = () => {
      browser.localStorage.setItem(
        'product:account',
        JSON.stringify({ subject: 'account-b', signedInAt: 1 }),
      );
      browser.localStorage.setItem(TOKEN_ACCOUNT_KEY, JSON.stringify(account('account-b', 300)));
      return problem(401, 'profile_erased');
    };

    await client.restore();

    expect(events).toEqual([erasedEvent({})]);
  });

  it('names nobody when a tab of an older version signed another account in', async () => {
    const { browser, server, restart } = await signedIn();
    browser.localStorage.setItem(
      'product:account',
      JSON.stringify({ subject: 'account-b', signedInAt: 1 }),
    );
    const { client, events } = restart();
    server.refresh = () => problem(401, 'profile_erased');

    await client.restore();

    expect(events).toEqual([erasedEvent({})]);
  });

  it.each(['no json', '7', JSON.stringify({ subject: 'account-a' })])(
    'names nobody with a damaged record: %s',
    async (record) => {
      const { browser, server, restart } = await signedIn();
      browser.localStorage.setItem(TOKEN_ACCOUNT_KEY, record);
      const { client, events } = restart();
      server.refresh = () => problem(401, 'profile_erased');

      await client.restore();

      expect(events).toEqual([erasedEvent({})]);
    },
  );
});

describe('the record of the last token', () => {
  it('holds nothing that a server accepts', async () => {
    const { browser } = await signedIn();

    const stored = JSON.stringify(storageEntries(browser.localStorage));

    expect(stored).toContain('account-a');
    expect(stored).not.toContain(token('account-a', 100));
    expect(stored).not.toMatch(/eyJ/u);
  });

  it('goes with the sign-out', async () => {
    const { browser, restart } = await signedIn();
    const { client } = restart();

    client.clearSession();

    expect(browser.localStorage.getItem(TOKEN_ACCOUNT_KEY)).toBeNull();
  });

  it('goes when the next token names no account', async () => {
    const { browser, server, restart } = await signedIn();
    server.refresh = () =>
      jsonResponse({
        accessToken: 'opaque',
        expiresAt: browser.now() + LIFETIME_MS,
        subject: 'account-a',
      });

    await restart().client.restore();

    expect(browser.localStorage.getItem(TOKEN_ACCOUNT_KEY)).toBeNull();
  });
});
