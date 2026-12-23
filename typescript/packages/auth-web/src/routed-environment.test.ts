import { describe, expect, it } from 'vitest';

import { BrowserSessionClient, routedSessionEnvironment } from './index.js';
import { required } from './test-support/browser-session.js';
import { CONFIG, sessionCalls, setup } from './test-support/session-backend.js';

const APP = 'https://app.example.test/';

async function returnFromProvider(query: (state: string) => string) {
  const { browser, server } = setup();
  const tab = browser.tab();
  await new BrowserSessionClient(CONFIG, tab.environment).login();
  const state = required(new URL(required(tab.navigations.at(-1))).searchParams.get('state'));
  tab.setCurrentUrl(`${APP}?${query(state)}`);
  const environment = routedSessionEnvironment(CONFIG.redirectUri, tab.environment);
  return { tab, server, state, client: new BrowserSessionClient(CONFIG, environment) };
}

describe('routedSessionEnvironment', () => {
  it('cleans the address before the client signs in with the answer', async () => {
    const { tab, server, client } = await returnFromProvider(
      (state) => `code=c&state=${state}&a=1`,
    );
    expect(tab.environment.currentUrl()).toBe(`${APP}?a=1`);
    expect(client.hasCallback()).toBe(true);
    await expect(client.handleCallback()).resolves.toBe(true);
    expect(sessionCalls(server, 'exchange')).toHaveLength(1);
    expect(client.hasCallback()).toBe(false);
  });

  it('leaves the address to the router while the client takes the answer', async () => {
    const { tab, client } = await returnFromProvider((state) => `code=c&state=${state}`);
    tab.setCurrentUrl(`${APP}sign-in`);
    await client.handleCallback();
    expect(tab.environment.currentUrl()).toBe(`${APP}sign-in`);
  });

  it('keeps the reason of a refused sign-in', async () => {
    const { tab, client } = await returnFromProvider(
      (state) => `error=access_denied&state=${state}`,
    );
    expect(tab.environment.currentUrl()).toBe(APP);
    await expect(client.handleCallback()).rejects.toMatchObject({
      code: 'authorization_failed',
      providerError: 'access_denied',
    });
  });

  it.each([APP, `${APP}?tab=one`, `${APP}items?code=c&state=s`])('leaves %s alone', (url) => {
    const tab = setup().browser.tab();
    tab.setCurrentUrl(url);
    const environment = routedSessionEnvironment(CONFIG.redirectUri, tab.environment);
    expect(tab.environment.currentUrl()).toBe(url);
    expect(new BrowserSessionClient(CONFIG, environment).hasCallback()).toBe(false);
    environment.replaceUrl(`${APP}next`);
    expect(environment.currentUrl()).toBe(`${APP}next`);
  });
});
