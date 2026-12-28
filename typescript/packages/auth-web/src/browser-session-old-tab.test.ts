import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { problem } from './test-support/browser-session.js';
import { LIFETIME_MS, sessionCalls } from './test-support/session-backend.js';
import { after, twoTabs } from './test-support/two-tabs.js';

const LATE = { type: 'signed-out', cause: 'refresh_rejected' };
const ANSWER_MS = 50;
const REFRESH_MS = 1000;
const SETTLED_MS = 10_000;
const refused = () => problem(401, 'session_expired');

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

const settle = () => vi.advanceTimersByTimeAsync(SETTLED_MS);

/** The next person is signed in, and a page of an older version is still open. It sends no numbers. */
async function nextPerson() {
  const tabs = await twoTabs();
  const { browser, server, jar, issue, now } = tabs;
  const client = await tabs.signInAs('user-2');
  await settle();
  const reasons = tabs.follow(client);
  server.refresh = () =>
    after(ANSWER_MS, () => (jar.cookie === undefined ? refused() : issue('user-2')()));
  const old = tabs.openTab().environment.openChannel?.('product:session');
  const removeAccount = () => {
    browser.localStorage.removeItem('product:account');
  };
  return {
    ...tabs,
    client,
    reasons,
    removeAccount,
    send: (message: object) => old?.postMessage(message),
    /** What a page of an older version does when the backend no longer knows the session. */
    endSession: () => {
      jar.cookie = undefined;
      removeAccount();
      old?.postMessage(LATE);
    },
    sessionOf: (subject: string) => ({
      type: 'session',
      accessToken: `${subject}-old-token`,
      expiresAt: now() + LIFETIME_MS,
      subject,
    }),
    refreshes: () => sessionCalls(server, 'refresh').length,
  };
}

describe('a sign-out without a number from a tab of an older version', () => {
  it.each(['refresh_rejected', 'signed_out', 'profile_erased', 'cleared'])(
    'keeps the session of the next person when it is late: %s',
    async (cause) => {
      const { client, reasons, send } = await nextPerson();

      send({ type: 'signed-out', cause });
      await settle();

      expect(reasons).toEqual([]);
      expect(client.account()?.subject).toBe('user-2');
      await expect(client.getAccessToken()).resolves.toBe('user-2-token');
    },
  );

  it('keeps that session also when the old tab removed its account from the storage', async () => {
    const { client, reasons, removeAccount, send } = await nextPerson();

    removeAccount();
    send(LATE);
    await settle();

    expect(reasons).toEqual([]);
    expect(client.account()?.subject).toBe('user-2');
    const refresh = client.getAccessToken({ forceRefresh: true });
    await settle();
    await expect(refresh).resolves.toBe('user-2-token');
  });

  it('ends the session at once when the person signs out in the old tab', async () => {
    const { client, reasons, refreshes, removeAccount, send } = await nextPerson();
    const before = refreshes();

    removeAccount();
    send({ type: 'signed-out', cause: 'cleared' });
    await vi.advanceTimersByTimeAsync(0);

    expect(reasons).toEqual(['signed_out']);
    expect(refreshes()).toBe(before);
    expect(client.hasSession()).toBe(false);
  });

  it('ends the session in every tab when it is over, without a request of the app', async () => {
    const { client, reasons, first, endSession } = await nextPerson();

    endSession();
    await settle();

    expect(reasons).toEqual(['refresh_rejected']);
    expect(first.hasSession()).toBe(false);
    expect(client.hasSession()).toBe(false);
    await expect(client.getAccessToken()).resolves.toBeUndefined();
  });

  it('ends the session when the backend refuses and the account is still in the storage', async () => {
    const { client, jar, reasons, send } = await nextPerson();

    jar.cookie = undefined;
    send(LATE);
    await settle();

    expect(reasons).toEqual(['refresh_rejected']);
    expect(client.hasSession()).toBe(false);
  });

  it.each([
    ['is offline', () => Promise.reject(new TypeError('offline'))],
    ['is busy', () => problem(503, 'busy')],
  ])(
    'keeps the session while the backend %s, and asks with the next refresh',
    async (_, answer) => {
      const { client, reasons, server, endSession } = await nextPerson();
      server.refresh = answer;

      endSession();
      await settle();

      expect(reasons).toEqual([]);
      await expect(client.getAccessToken()).resolves.toBe('user-2-token');

      server.refresh = refused;
      await expect(client.getAccessToken({ forceRefresh: true })).resolves.toBeUndefined();
      expect(reasons).toEqual(['refresh_rejected']);
    },
  );

  it('keeps the session after an outage when the backend still knows it', async () => {
    const { client, issue, reasons, removeAccount, send, server } = await nextPerson();
    server.refresh = () => problem(503, 'busy');
    removeAccount();
    send(LATE);
    await settle();

    server.refresh = issue('user-2');
    await expect(client.getAccessToken({ forceRefresh: true })).resolves.toBe('user-2-token');

    expect(reasons).toEqual([]);
    expect(client.account()?.subject).toBe('user-2');
  });

  it('asks once more at most for messages that arrive while the question is open', async () => {
    const { reasons, refreshes, send } = await nextPerson();
    const before = refreshes();

    for (let count = 0; count < 5; count += 1) send(LATE);
    await settle();

    expect(refreshes() - before).toBe(2);
    expect(reasons).toEqual([]);
  });

  it('asks again when a sign-out arrives while the answer is on its way', async () => {
    const { client, issue, reasons, send, server, endSession } = await nextPerson();
    const answers = [() => after(REFRESH_MS, issue('user-2'))];
    server.refresh = () => (answers.shift() ?? refused)();

    send(LATE);
    await vi.advanceTimersByTimeAsync(REFRESH_MS / 2);
    endSession();
    await settle();

    expect(reasons).toEqual(['refresh_rejected']);
    expect(client.hasSession()).toBe(false);
  });

  it('asks again after a refresh that began before the message', async () => {
    const { client, issue, reasons, server, endSession } = await nextPerson();
    const answers = [() => after(REFRESH_MS, issue('user-2'))];
    server.refresh = () => (answers.shift() ?? refused)();

    const refresh = client.getAccessToken({ forceRefresh: true });
    await vi.advanceTimersByTimeAsync(REFRESH_MS / 2);
    endSession();
    await settle();

    await refresh;
    expect(reasons).toEqual(['refresh_rejected']);
  });

  it('stays signed out when the person signs out while the question is open', async () => {
    const { client, deleteCookie, issue, reasons, send, server } = await nextPerson();
    server.refresh = () => after(REFRESH_MS, issue('user-2'));
    server.logout = deleteCookie;

    send(LATE);
    await vi.advanceTimersByTimeAsync(REFRESH_MS / 2);
    const signedOut = client.logout({ endIdpSession: false });
    await settle();
    await signedOut;

    expect(reasons).toEqual([]);
    expect(client.hasSession()).toBe(false);
    await expect(client.getAccessToken()).resolves.toBeUndefined();
  });

  it('does not bring a cleared session back with a late answer', async () => {
    const { client, issue, send, server } = await nextPerson();
    server.refresh = () => after(REFRESH_MS, issue('user-2'));

    send(LATE);
    await vi.advanceTimersByTimeAsync(REFRESH_MS / 2);
    client.clearSession();
    await settle();

    expect(client.hasSession()).toBe(false);
  });
});

describe('a session without a number from a tab of an older version', () => {
  it('is taken when the storage names its account', async () => {
    const { client, reasons, send, sessionOf } = await nextPerson();

    send(sessionOf('user-2'));
    await settle();

    await expect(client.getAccessToken()).resolves.toBe('user-2-old-token');
    expect(reasons).toEqual([]);
  });

  it('does not show the account from before to the next person', async () => {
    const { client, reasons, send, sessionOf } = await nextPerson();

    send(sessionOf('user-1'));
    await settle();

    expect(reasons).toEqual([]);
    expect(client.account()?.subject).toBe('user-2');
    await expect(client.getAccessToken()).resolves.toBe('user-2-token');
  });

  it('follows the backend when another account signed in', async () => {
    const { client, issue, reasons, send, server, sessionOf } = await nextPerson();
    server.refresh = issue('user-3');

    send(sessionOf('user-3'));
    await settle();

    expect(reasons).toEqual(['account_changed']);
    await expect(client.getAccessToken()).resolves.toBe('user-3-token');
  });

  it('does not sign anybody in after a sign-out', async () => {
    const { client, send, sessionOf } = await nextPerson();
    client.clearSession();

    send(sessionOf('user-2'));
    await settle();

    expect(client.hasSession()).toBe(false);
  });
});
