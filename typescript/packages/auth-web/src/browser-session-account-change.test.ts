import { describe, expect, it } from 'vitest';

import { BrowserSessionClient, type SessionExpiredReason } from './index.js';
import { jsonResponse, problem } from './test-support/browser-session.js';
import {
  CONFIG,
  LIFETIME_MS,
  sessionCalls,
  setup,
  signIn,
} from './test-support/session-backend.js';

function deferredResponse() {
  let resolve: (response: Response) => void = () => undefined;
  const promise = new Promise<Response>((settle) => {
    resolve = settle;
  });
  return { promise, resolve };
}

function setupAccounts() {
  const { browser, server, now } = setup();
  const issue = (subject: string, accessToken = `${subject}-token`) =>
    jsonResponse({ accessToken, expiresAt: now() + LIFETIME_MS, subject });
  const openTab = (options: { readonly coordinated?: boolean } = {}) => {
    const client = new BrowserSessionClient(CONFIG, browser.tab(options).environment);
    const reasons: SessionExpiredReason[] = [];
    client.onSessionExpired(({ reason }) => reasons.push(reason));
    return { client, reasons };
  };
  const signInAs = (
    subject: string,
    { accessToken, waits = true }: { readonly accessToken?: string; readonly waits?: boolean } = {},
  ) => {
    server.exchange = () => issue(subject, accessToken);
    return signIn(browser.tab({ waits }));
  };
  return { server, issue, openTab, signInAs };
}

async function aliceThenBob() {
  const accounts = setupAccounts();
  const alice = accounts.openTab();
  await accounts.signInAs('alice');
  await expect(alice.client.getAccessToken()).resolves.toBe('alice-token');
  const bobsClient = await accounts.signInAs('bob');
  await Promise.resolve();
  return { ...accounts, alice, bobsClient };
}

describe('BrowserSessionClient when another tab signs in as another account', () => {
  it('reports the change once and then resolves the new account', async () => {
    const { alice } = await aliceThenBob();

    expect(alice.reasons).toEqual(['account_changed']);
    await expect(alice.client.getAccessToken()).resolves.toBe('bob-token');
    expect(alice.client.account()).toMatchObject({ subject: 'bob' });
  });

  it('reports the change in a tab that only read the account hint', async () => {
    const { openTab, signInAs } = setupAccounts();
    await signInAs('alice');
    const { reasons } = openTab();

    await signInAs('bob');
    await Promise.resolve();

    expect(reasons).toEqual(['account_changed']);
  });

  it('stays silent for a refresh of the same account', async () => {
    const { server, issue, alice, bobsClient } = await aliceThenBob();
    server.refresh = () => issue('bob', 'bob-rotated');

    await bobsClient.getAccessToken({ forceRefresh: true });
    await Promise.resolve();

    await expect(alice.client.getAccessToken()).resolves.toBe('bob-rotated');
    expect(alice.reasons).toEqual(['account_changed']);
  });

  it('keeps the new session when the old token is rejected late', async () => {
    const { server, issue, alice, bobsClient } = await aliceThenBob();
    server.refresh = () => issue('bob', 'bob-rotated');

    await alice.client.getAccessToken({ forceRefresh: true });

    expect(alice.client.hasSession()).toBe(true);
    await expect(bobsClient.getAccessToken()).resolves.toBe('bob-rotated');
    expect(alice.reasons).toEqual(['account_changed']);
  });

  it('gives a call from the old account no token of the new one', async () => {
    const { server, issue, openTab, signInAs } = setupAccounts();
    const alice = openTab();
    await signInAs('alice');
    const refreshed = deferredResponse();
    server.refresh = () => refreshed.promise;
    const oldCall = alice.client.getAccessToken({ forceRefresh: true });
    await expect.poll(() => sessionCalls(server, 'refresh')).toHaveLength(1);

    await signInAs('bob', { waits: false });
    await Promise.resolve();
    const newCall = alice.client.getAccessToken({ forceRefresh: true });
    refreshed.resolve(issue('alice', 'alice-rotated'));

    await expect(oldCall).resolves.toBeUndefined();
    await expect(newCall).resolves.toBe('bob-token');
  });

  it('gives no token of the new account to a call that only knew the old account hint', async () => {
    const { server, issue, openTab, signInAs } = setupAccounts();
    const { client } = openTab({ coordinated: false });
    await signInAs('alice');
    const refreshed = deferredResponse();
    server.refresh = () => refreshed.promise;
    const alicesCall = client.getAccessToken();
    await expect.poll(() => sessionCalls(server, 'refresh')).toHaveLength(1);

    await signInAs('bob');
    const bobsCall = client.getAccessToken();
    refreshed.resolve(issue('bob'));

    await expect(alicesCall).resolves.toBeUndefined();
    await expect(bobsCall).resolves.toBe('bob-token');
  });

  it('keeps the new session when the refresh of the old one is rejected', async () => {
    const { server, openTab, signInAs } = setupAccounts();
    const alice = openTab();
    await signInAs('alice');
    const refreshed = deferredResponse();
    server.refresh = () => refreshed.promise;
    const oldCall = alice.client.getAccessToken({ forceRefresh: true });
    await expect.poll(() => sessionCalls(server, 'refresh')).toHaveLength(1);

    const bobsClient = await signInAs('bob', { waits: false });
    refreshed.resolve(problem(401, 'session_expired'));
    await oldCall;

    expect(alice.client.hasSession()).toBe(true);
    await expect(bobsClient.getAccessToken()).resolves.toBe('bob-token');
    expect(alice.reasons).toEqual(['account_changed']);
  });

  it('reports the change when its own refresh returns another account', async () => {
    const { server, issue, openTab, signInAs } = setupAccounts();
    await signInAs('alice');
    const { client, reasons } = openTab();
    server.refresh = () => issue('bob');

    await expect(client.getAccessToken()).resolves.toBeUndefined();

    expect(reasons).toEqual(['account_changed']);
    await expect(client.getAccessToken()).resolves.toBe('bob-token');
  });

  it('says nothing to a tab that was signed out', async () => {
    const { alice, bobsClient, signInAs } = await aliceThenBob();
    bobsClient.clearSession();
    await Promise.resolve();

    await signInAs('carol');
    await Promise.resolve();

    expect(alice.reasons).toEqual(['account_changed', 'signed_out']);
  });
});

describe('BrowserSessionClient when the same account signs in again in another tab', () => {
  it.each([
    ['is answered', (issue: (subject: string, token: string) => Response) => issue('alice', 'old')],
    ['is rejected', () => problem(401, 'session_expired')],
  ])('uses the new session when the refresh of the old one %s late', async (_name, answer) => {
    const { server, issue, openTab, signInAs } = setupAccounts();
    const { client, reasons } = openTab();
    await signInAs('alice');
    const refreshed = deferredResponse();
    server.refresh = () => refreshed.promise;
    const oldCall = client.getAccessToken({ forceRefresh: true });
    await expect.poll(() => sessionCalls(server, 'refresh')).toHaveLength(1);

    await signInAs('alice', { accessToken: 'new-sign-in', waits: false });
    await Promise.resolve();
    refreshed.resolve(answer(issue));

    await expect(oldCall).resolves.toBe('new-sign-in');
    await expect(client.getAccessToken()).resolves.toBe('new-sign-in');
    expect(reasons).toEqual([]);
  });
});
