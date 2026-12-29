import { isRecord, parseJson } from '@baukit/type-guards';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { BrowserSessionClient } from './index.js';
import {
  FAST_POLLING,
  jsonResponse,
  requestUrl,
  required,
  type Tab,
} from './test-support/browser-session.js';
import {
  ACCESS_TOKEN,
  API,
  CONFIG,
  sessionCalls,
  setup,
  storageEntries,
  type Backend,
} from './test-support/session-backend.js';

const CODE = 'one-time-invitation';
const ROUTE = `/invite/${CODE}`;
const RETURN_KEY = /^[\w-]{43}$/u;

const load = (tab: Tab) => new BrowserSessionClient(CONFIG, tab.environment);

function answer(tab: Tab, parameters: Record<string, string>): BrowserSessionClient {
  const state = required(new URL(required(tab.navigations.at(-1))).searchParams.get('state'));
  tab.setCurrentUrl(`${CONFIG.redirectUri}?${new URLSearchParams({ state, ...parameters })}`);
  return load(tab);
}

function bodies(server: Backend, endpoint: string): Record<string, unknown>[] {
  return sessionCalls(server, endpoint).map(({ init }) => {
    if (typeof init?.body !== 'string') throw new Error('Expected a JSON body.');
    return required(parseJson(init.body, isRecord));
  });
}

/** A backend with one cookie for the browser, like the real one. `hold` replaces its answer. */
function holdingBackend(hold?: (init: RequestInit | undefined) => Promise<Response>) {
  const { server, browser, now } = setup();
  let cookie: { returnKey: unknown; route: unknown } | undefined;
  let exchangeStatus = 200;
  const plain = server.fetch;
  server.fetch = async (input, init) => {
    const url = requestUrl(input);
    const answered = await (url === `${API}/auth/session/return` && hold !== undefined
      ? (server.calls.push({ url, init }), hold(init))
      : plain(input, init));
    if (url === `${API}/auth/session/return` && hold === undefined) {
      const { returnKey, route } = required(bodies(server, 'return').at(-1));
      cookie = { returnKey, route };
      return new Response(null, { status: 204 });
    }
    if (url !== `${API}/auth/session/exchange`) return answered;
    if (exchangeStatus !== 200) return jsonResponse({}, exchangeStatus);
    const { returnKey } = required(bodies(server, 'exchange').at(-1));
    const isFitting = cookie !== undefined && cookie.returnKey === returnKey;
    const returnRoute = isFitting ? cookie?.route : undefined;
    if (isFitting) cookie = undefined;
    return jsonResponse({
      accessToken: ACCESS_TOKEN,
      expiresAt: now() + 300_000,
      subject: 'user-1',
      returnRoute,
    });
  };
  return {
    server,
    browser,
    answerExchange: (status: number) => {
      exchangeStatus = status;
    },
  };
}

afterEach(() => {
  vi.useRealTimers();
});

describe('a page with a one-time code', () => {
  it('comes back once after the sign-in, from a random key in the tab', async () => {
    const { server, browser } = holdingBackend();
    const tab = browser.tab();
    await load(tab).login({ returnRoute: ROUTE });

    const [held] = bodies(server, 'return');
    expect(held).toEqual({ returnKey: expect.stringMatching(RETURN_KEY) as string, route: ROUTE });
    const client = answer(tab, { code: 'c' });
    await expect(client.handleCallback()).resolves.toBe(true);

    expect(bodies(server, 'exchange')).toMatchObject([{ returnKey: held?.['returnKey'] }]);
    expect(client.takeReturnRoute()).toBe(ROUTE);
    expect(client.takeReturnRoute()).toBeUndefined();
  });

  it('never puts the code into storage, an address or a message to other tabs', async () => {
    const { browser } = holdingBackend();
    const tab = browser.tab();
    const setItem = vi.spyOn(tab.sessionStorage, 'setItem');
    await load(tab).login({ returnRoute: ROUTE, entry: 'register' });
    void answer(tab, { error: 'login_required' }).handleCallback();
    await vi.waitFor(() => {
      expect(tab.navigations).toHaveLength(2);
    }, FAST_POLLING);
    const client = answer(tab, { code: 'c' });
    await client.handleCallback();

    expect(client.takeReturnRoute()).toBe(ROUTE);
    expect(setItem).toHaveBeenCalled();
    const seen = [
      setItem.mock.calls,
      storageEntries(tab.sessionStorage),
      storageEntries(browser.localStorage),
      tab.navigations,
      tab.environment.currentUrl(),
      browser.hub.posted,
    ];
    expect(JSON.stringify(seen)).not.toContain(CODE);
  });

  it('keeps its key through both requests of a registration', async () => {
    const { server, browser } = holdingBackend();
    const tab = browser.tab();
    await load(tab).login({ returnRoute: ROUTE, entry: 'register' });
    void answer(tab, { error: 'login_required' }).handleCallback();
    await vi.waitFor(() => {
      expect(tab.navigations).toHaveLength(2);
    }, FAST_POLLING);

    const client = answer(tab, { code: 'c' });
    await client.handleCallback();

    expect(sessionCalls(server, 'return')).toHaveLength(1);
    expect(bodies(server, 'exchange')[0]?.['returnKey']).toBe(
      bodies(server, 'return')[0]?.['returnKey'],
    );
    expect(client.takeReturnRoute()).toBe(ROUTE);
  });

  it('opens after a second try when the person stopped the first one', async () => {
    const { server, browser } = holdingBackend();
    const tab = browser.tab();
    await load(tab).login({ returnRoute: ROUTE });
    const stopped = answer(tab, { error: 'access_denied' });
    await expect(stopped.handleCallback()).rejects.toMatchObject({ reason: 'access_denied' });

    await stopped.login();
    const client = answer(tab, { code: 'c' });
    await client.handleCallback();

    expect(sessionCalls(server, 'return')).toHaveLength(1);
    expect(client.takeReturnRoute()).toBe(ROUTE);
  });

  it('opens after a second try when the backend failed the exchange', async () => {
    const { browser, answerExchange } = holdingBackend();
    const tab = browser.tab();
    await load(tab).login({ returnRoute: ROUTE });
    answerExchange(503);
    const failed = answer(tab, { code: 'c' });
    await expect(failed.handleCallback()).rejects.toMatchObject({ code: 'token_exchange_failed' });
    expect(failed.takeReturnRoute()).toBeUndefined();

    answerExchange(200);
    await failed.login();
    const client = answer(tab, { code: 'c2' });
    await client.handleCallback();

    expect(client.takeReturnRoute()).toBe(ROUTE);
  });

  it.each([
    ['another page', (client: BrowserSessionClient) => client.login({ returnRoute: null })],
    [
      'a cleared session',
      (client: BrowserSessionClient) => {
        client.clearSession();
        return client.login();
      },
    ],
  ])('is forgotten after %s', async (_name, signInAgain) => {
    const { server, browser } = holdingBackend();
    const tab = browser.tab();
    await load(tab).login({ returnRoute: ROUTE });
    const stopped = answer(tab, { error: 'access_denied' });
    await expect(stopped.handleCallback()).rejects.toThrow();

    await signInAgain(stopped);
    const client = answer(tab, { code: 'c' });
    await client.handleCallback();

    expect(bodies(server, 'exchange')[0]).not.toHaveProperty('returnKey');
    expect(client.takeReturnRoute()).toBeUndefined();
  });

  it('opens in the tab that pressed last, and the other one gets nothing', async () => {
    const { browser } = holdingBackend();
    const [first, second] = [browser.tab(), browser.tab()];
    await load(first).login({ returnRoute: '/invite/first' });
    await load(second).login({ returnRoute: '/invite/second' });

    const firstClient = answer(first, { code: 'c' });
    await firstClient.handleCallback();
    const secondClient = answer(second, { code: 'c2' });
    await secondClient.handleCallback();

    expect(firstClient.takeReturnRoute()).toBeUndefined();
    expect(secondClient.takeReturnRoute()).toBe('/invite/second');
  });

  it('is gone when the session is cleared before the app took it', async () => {
    const { browser } = holdingBackend();
    const tab = browser.tab();
    await load(tab).login({ returnRoute: ROUTE });
    const client = answer(tab, { code: 'c' });
    await client.handleCallback();

    client.clearSession();

    expect(client.takeReturnRoute()).toBeUndefined();
  });

  it('is gone when another tab signs out before the app took it', async () => {
    const { browser } = holdingBackend();
    const [tab, other] = [browser.tab(), browser.tab()];
    const otherClient = load(other);
    await load(tab).login({ returnRoute: ROUTE });
    const client = answer(tab, { code: 'c' });
    await client.handleCallback();

    await otherClient.logout({ endIdpSession: false });

    expect(client.takeReturnRoute()).toBeUndefined();
  });

  it('stays when another tab renews the token of the same account before the app took it', async () => {
    const { browser } = holdingBackend();
    const [tab, other] = [browser.tab(), browser.tab()];
    await load(tab).login({ returnRoute: ROUTE });
    const client = answer(tab, { code: 'c' });
    await client.handleCallback();

    await load(other).getAccessToken({ forceRefresh: true });

    expect(client.takeReturnRoute()).toBe(ROUTE);
  });

  it('is gone when another tab signs in as another account before the app took it', async () => {
    const { server, browser, now } = setup();
    let subject = 'user-1';
    server.exchange = () =>
      jsonResponse({
        accessToken: ACCESS_TOKEN,
        expiresAt: now() + 300_000,
        subject,
        returnRoute: subject === 'user-1' ? ROUTE : undefined,
      });
    const [tab, other] = [browser.tab(), browser.tab()];
    await load(tab).login();
    const client = answer(tab, { code: 'c' });
    await client.handleCallback();

    subject = 'user-2';
    await load(other).login();
    await answer(other, { code: 'c2' }).handleCallback();

    expect(client.takeReturnRoute()).toBeUndefined();
  });

  it.each([
    ['an older backend', () => Promise.resolve(new Response(null, { status: 404 }))],
    ['a rate limit', () => Promise.resolve(new Response(null, { status: 429 }))],
    ['a network error', () => Promise.reject(new TypeError('network'))],
  ])('does not stop the sign-in for %s', async (_name, hold) => {
    const { server, browser } = holdingBackend(hold);
    const tab = browser.tab();
    await load(tab).login({ returnRoute: ROUTE });
    const client = answer(tab, { code: 'c' });

    await expect(client.handleCallback()).resolves.toBe(true);
    expect(bodies(server, 'exchange')[0]).not.toHaveProperty('returnKey');
    expect(client.takeReturnRoute()).toBeUndefined();
  });

  it('waits 2 seconds at most for a request that hangs, also when it ignores the abort', async () => {
    const { browser } = holdingBackend(() => new Promise<Response>(() => undefined));
    const tab = browser.tab();
    vi.useFakeTimers();
    void load(tab).login({ returnRoute: ROUTE });

    await vi.advanceTimersByTimeAsync(1900);
    expect(tab.navigations).toHaveLength(0);
    await vi.advanceTimersByTimeAsync(100);
    await vi.waitFor(() => {
      expect(tab.navigations).toHaveLength(1);
    }, FAST_POLLING);
  });

  it('sends nothing for a normal page', async () => {
    const { server, browser } = holdingBackend();
    const tab = browser.tab();
    await load(tab).login();
    const client = answer(tab, { code: 'c' });
    await client.handleCallback();

    expect(sessionCalls(server, 'return')).toHaveLength(0);
    expect(Object.keys(bodies(server, 'exchange')[0] ?? {}).sort()).toEqual([
      'code',
      'codeVerifier',
      'redirectUri',
    ]);
  });

  it.each([42, '', `/invite/${'x'.repeat(1024)}`, { route: ROUTE }])(
    'ignores the return route %j of an answer',
    async (returnRoute) => {
      const { server, browser, now } = setup();
      server.exchange = () =>
        jsonResponse({
          accessToken: ACCESS_TOKEN,
          expiresAt: now() + 300_000,
          subject: 'user-1',
          returnRoute,
        });
      const tab = browser.tab();
      await load(tab).login();
      const client = answer(tab, { code: 'c' });

      await expect(client.handleCallback()).resolves.toBe(true);
      expect(client.takeReturnRoute()).toBeUndefined();
    },
  );
});
