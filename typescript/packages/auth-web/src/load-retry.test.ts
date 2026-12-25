import { beforeEach, describe, expect, it, vi } from 'vitest';

import { ClerkWebClient } from './clerk.js';
import { BrowserSessionClient, OidcClient } from './index.js';
import { discoveryResponse, fakeBrowser, required } from './test-support/browser-session.js';
import { CONFIG, setup } from './test-support/session-backend.js';
import { WorkOsWebClient } from './workos.js';

const sdk = vi.hoisted(() => ({
  clerkLoad: vi.fn(() => Promise.resolve()),
  workosCreate: vi.fn(() => Promise.resolve({ getUser: () => ({ id: 'user' }) })),
}));
vi.mock('@clerk/clerk-js', () => ({
  Clerk: class {
    session = {};
    load = sdk.clerkLoad;
    loaded = true;
    addListener = () => () => undefined;
  },
}));
vi.mock('@workos-inc/authkit-js', () => ({ createClient: sdk.workosCreate }));

const OFFLINE = new TypeError('offline');

beforeEach(() => {
  vi.clearAllMocks();
});

const CASES = [
  {
    name: 'OIDC discovery',
    create: () => {
      const browser = fakeBrowser(() => Promise.resolve(discoveryResponse()));
      const client = new OidcClient(CONFIG, browser.tab().environment);
      return { load: (): Promise<unknown> => client.discover(), attempts: browser.fetch };
    },
  },
  {
    name: 'the Clerk SDK load',
    create: () => {
      const client = new ClerkWebClient({
        publishableKey: 'pk_test',
        redirectUri: 'https://app.test',
      });
      return { load: (): Promise<unknown> => client.handleCallback(), attempts: sdk.clerkLoad };
    },
  },
  {
    name: 'the WorkOS SDK load',
    create: () => {
      const client = new WorkOsWebClient({ clientId: 'client', redirectUri: 'https://app.test' });
      return { load: (): Promise<unknown> => client.handleCallback(), attempts: sdk.workosCreate };
    },
  },
];

describe.each(CASES)('$name', ({ create }) => {
  it('starts one new shared attempt after a failed one', async () => {
    const { load, attempts } = create();
    attempts.mockRejectedValueOnce(OFFLINE);
    const failed = await Promise.allSettled([load(), load()]);
    expect(failed.map(({ status }) => status)).toEqual(['rejected', 'rejected']);
    expect(attempts).toHaveBeenCalledTimes(1);

    await Promise.all([load(), load()]);
    await load();
    expect(attempts).toHaveBeenCalledTimes(2);
  });

  it('keeps the newer attempt when several callers retry the same failure', async () => {
    const { load, attempts } = create();
    attempts.mockRejectedValueOnce(OFFLINE);
    const retry = () => load().catch(() => load());
    await Promise.all([retry(), retry(), retry()]);
    expect(attempts).toHaveBeenCalledTimes(2);
  });
});

describe('BrowserSessionClient callback', () => {
  it('keeps a failed exchange, because its code is spent, and still allows a new login', async () => {
    const { browser } = setup();
    const tab = browser.tab();
    const client = new BrowserSessionClient(CONFIG, tab.environment);
    await client.login();
    const state = required(new URL(required(tab.navigations.at(-1))).searchParams.get('state'));
    tab.setCurrentUrl(`https://app.example.test/?code=one-time-code&state=${state}`);
    browser.fetch.mockClear().mockRejectedValueOnce(OFFLINE);

    await expect(client.handleCallback()).rejects.toMatchObject({ code: 'token_exchange_failed' });
    await expect(client.handleCallback()).rejects.toMatchObject({ code: 'token_exchange_failed' });
    expect(browser.fetch).toHaveBeenCalledTimes(1);

    await client.login();
    expect(tab.navigations).toHaveLength(2);
  });
});
