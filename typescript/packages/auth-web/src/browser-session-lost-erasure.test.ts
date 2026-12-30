import { unverifiedTokenAccount } from '@baukit/api-runtime/token-account';
import { fakeAccessToken } from '@baukit/api-runtime/testing';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { HAND_OVER_MS } from './erasure-reports.js';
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

  it('leaves nothing about the person when a tab of an older version took only the account away', async () => {
    const { browser, restart } = await signedIn();
    browser.localStorage.removeItem('product:account');
    expect(browser.localStorage.getItem(TOKEN_ACCOUNT_KEY)).toContain('account-a');

    await expect(restart().client.restore()).resolves.toBe(false);

    expect(browser.localStorage.getItem(TOKEN_ACCOUNT_KEY)).toBeNull();
  });

  it('leaves nothing about the person when a tab of an older version tells it', async () => {
    const { browser, restart } = await signedIn();
    const { events } = restart();
    browser.localStorage.removeItem('product:account');
    const generation = Number(browser.localStorage.getItem('product:session-generation'));

    const erased = { account: account('account-a', 100) };
    browser.hub
      .open('product:session')
      .postMessage({ type: 'signed-out', cause: 'cleared', erased, generation });

    await expect.poll(() => events).toEqual([erasedEvent(erased)]);
    expect(browser.localStorage.getItem(TOKEN_ACCOUNT_KEY)).toBeNull();
  });

  it('ends the session also when the storage has no space for the report', async () => {
    const { browser, server, restart } = await signedIn();
    const { client, events } = restart();
    server.refresh = () => problem(401, 'profile_erased');
    const { localStorage } = browser;
    const store = localStorage.setItem.bind(localStorage);
    vi.spyOn(localStorage, 'setItem').mockImplementation((key, value) => {
      if (key.endsWith(':erased')) throw new DOMException('full', 'QuotaExceededError');
      store(key, value);
    });

    await expect(client.restore()).resolves.toBe(false);

    expect(client.hasSession()).toBe(false);
    expect(events).toEqual([erasedEvent({ account: account('account-a', 100) })]);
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

describe('a page that closes before the app stored what has to go', () => {
  const storedIn = (browser: Browser) =>
    storageEntries(browser.localStorage).map(([key, value]) => [key, value ?? ''] as const);

  const asStored = (entries: ReturnType<typeof storedIn>) => {
    const { browser } = setup();
    for (const [key, value] of entries) browser.localStorage.setItem(key, value);
    const client = new BrowserSessionClient(CONFIG, browser.tab().environment);
    const heard: object[] = [];
    client.onOtherProfileErased((erased) => heard.push(erased));
    return { browser, client, heard };
  };

  async function closedAtTheEvent() {
    const { browser, server, restart } = await signedIn();
    const { client } = restart();
    const atTheEvent: ReturnType<typeof storedIn>[] = [];
    client.onSessionExpired(() => {
      atTheEvent.push(storedIn(browser));
    });
    server.refresh = () => problem(401, 'profile_erased');
    await client.restore();
    return { browser, stored: atTheEvent[0] ?? [] };
  }

  afterEach(() => {
    vi.useRealTimers();
  });

  it('hears the account again at the next start, signed out', async () => {
    const { stored } = await closedAtTheEvent();

    const { client, heard } = asStored(stored);

    expect(heard).toEqual([{ account: account('account-a', 100) }]);
    expect(client.hasSession()).toBe(false);
  });

  it('hears it again until a page stayed open long enough', async () => {
    const { stored } = await closedAtTheEvent();
    vi.useFakeTimers();
    const { browser } = asStored(stored);
    vi.advanceTimersByTime(HAND_OVER_MS - 1);
    const early = asStored(storedIn(browser));
    expect(early.heard).toHaveLength(1);

    vi.advanceTimersByTime(HAND_OVER_MS);

    expect(asStored(storedIn(browser)).heard).toEqual([]);
    expect(JSON.stringify(storageEntries(early.browser.localStorage))).not.toContain('account-a');
  });

  it('tells only the listener that is new', async () => {
    const { stored } = await closedAtTheEvent();
    const { client, heard } = asStored(stored);
    const heardLater: object[] = [];

    client.onOtherProfileErased((erased) => heardLater.push(erased));

    expect(heardLater).toEqual([{ account: account('account-a', 100) }]);
    expect(heard).toHaveLength(1);
  });

  it('hears nothing about a profile that the app deleted itself', async () => {
    const { browser, restart } = await signedIn();
    restart().client.clearSession({ reason: 'profile_erased', erased: { profileId: 'profile-a' } });

    const { heard } = asStored(storedIn(browser));

    expect(heard).toEqual([]);
  });

  it.each(['no json', '7', '{}'])('hears nothing from a damaged record: %s', (record) => {
    expect(asStored([['product:erased', record]]).heard).toEqual([]);
  });
});

describe('an answer that must not delete the data of somebody else', () => {
  it.each([
    ['another code', () => problem(401, 'session_expired')],
    ['no JSON', () => new Response('profile_erased', { status: 401 })],
    ['a code outside the envelope', () => jsonResponse({ code: 'profile_erased' }, 401)],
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
