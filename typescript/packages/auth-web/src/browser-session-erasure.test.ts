import { describe, expect, expectTypeOf, it, vi } from 'vitest';

import { BrowserSessionClient, type ErasedProfile, type SessionExpiredEvent } from './index.js';
import type { Browser } from './test-support/browser-session.js';
import { CONFIG, setup, signIn } from './test-support/session-backend.js';

const ACCOUNT = {
  issuer: 'https://issuer.example.test',
  subject: 'account-a',
  tokenIssuedAt: 100,
  tokenId: 'token',
};

async function twoTabs() {
  const { browser } = setup();
  const other = new BrowserSessionClient(CONFIG, browser.tab().environment);
  const client = await signIn(browser.tab());
  await Promise.resolve();
  const events: SessionExpiredEvent[] = [];
  other.onSessionExpired((event) => events.push(event));
  return { browser, client, other, events };
}

function send(browser: Browser, message: object): Promise<void> {
  browser.hub.open('product:session').postMessage(message);
  return Promise.resolve();
}

describe('an erasure that ends the session of other tabs', () => {
  it.each<ErasedProfile>([
    { profileId: 'profile-a', account: ACCOUNT },
    { profileId: 'profile-a', account: { ...ACCOUNT, sessionId: 'session' } },
    { profileId: 'profile-a' },
    { account: ACCOUNT },
  ])('names the erased profile in every tab: %j', async (erased) => {
    const { client, other, events } = await twoTabs();
    const ownEvents = vi.fn();
    client.onSessionExpired(ownEvents);

    client.clearSession({ reason: 'profile_erased', erased });
    await Promise.resolve();

    const event = { type: 'session-expired', reason: 'profile_erased', erased };
    expect(ownEvents).toHaveBeenCalledExactlyOnceWith(event);
    expect(events).toEqual([event]);
    expect(other.hasSession()).toBe(false);
  });

  it('is a sign-out in other tabs when the refused request knew nobody', async () => {
    const { client, events } = await twoTabs();

    client.clearSession({ reason: 'profile_erased', erased: {} });
    await Promise.resolve();

    expect(events).toEqual([{ type: 'session-expired', reason: 'signed_out' }]);
  });

  it('is a sign-out in other tabs when a caller without types leaves out the name', async () => {
    const { client, events } = await twoTabs();

    const options = { reason: 'profile_erased' as const };
    expectTypeOf(options).not.toExtend<Parameters<typeof client.clearSession>[0]>();
    const untyped: { clearSession(options: object): void } = client;
    untyped.clearSession(options);
    await Promise.resolve();

    expect(client.hasSession()).toBe(false);
    expect(events).toEqual([{ type: 'session-expired', reason: 'signed_out' }]);
  });

  it('is a sign-out for a tab of an older version', async () => {
    const { browser, client } = await twoTabs();

    client.clearSession({ reason: 'profile_erased', erased: { account: ACCOUNT } });

    expect(browser.hub.posted.at(-1)).toMatchObject({ type: 'signed-out', cause: 'cleared' });
  });

  it('is a sign-out when a tab of an older version reports it', async () => {
    const { browser, events } = await twoTabs();

    await send(browser, { type: 'signed-out', cause: 'profile_erased' });

    expect(events).toEqual([{ type: 'session-expired', reason: 'signed_out' }]);
  });

  it.each([
    'text',
    { profileId: 7 },
    { account: { ...ACCOUNT, issuer: '' } },
    { account: { ...ACCOUNT, tokenIssuedAt: '100' } },
    { account: { ...ACCOUNT, tokenId: undefined } },
  ])('ignores a malformed name: %j', async (erased) => {
    const { browser, events } = await twoTabs();

    await send(browser, { type: 'signed-out', cause: 'cleared', erased });

    expect(events).toEqual([{ type: 'session-expired', reason: 'signed_out' }]);
  });
});
