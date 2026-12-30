import { expect, it } from 'vitest';

import { BrowserSessionClient, OidcClient } from './index.js';
import { discoveryResponse, jsonResponse, requestUrl } from './test-support/browser-session.js';
import { CONFIG, returnFromLogin, setup, signIn } from './test-support/session-backend.js';

const SECRET = 'token-secret';
const DISCOVERY = '/.well-known/openid-configuration';
const loginPage = () => new Response('<html>Sign in</html>');
const wrongShape = () => jsonResponse({ accessToken: SECRET, subject: 'person@example.test' });
const offline = () => Promise.reject(new TypeError('Failed to fetch'));

function follow(client: Pick<BrowserSessionClient, 'subscribeFailure'>): Error[] {
  const told: Error[] = [];
  client.subscribeFailure((failure) => told.push(failure));
  return told;
}

const names = (told: readonly Error[]) => told.map(({ name }) => name);

it.each([
  ['an answer of the wrong shape', wrongShape, ['OidcError invalid_token_response']],
  ['a login page', loginPage, []],
  ['no network', offline, []],
  ['an outage of the backend', () => new Response('{}', { status: 503 }), []],
  ['too many requests', () => new Response('{}', { status: 429 }), []],
  ['the end of the session', () => new Response('{}', { status: 401 }), []],
])('tells the refresh failure behind %s at most once', async (_what, answer, expected) => {
  const { browser, server } = setup();
  const client = await signIn(browser.tab());
  const told = follow(client);
  server.refresh = answer;
  for (let attempt = 0; attempt < 3; attempt += 1) {
    await client.getAccessToken({ forceRefresh: true }).catch(() => undefined);
  }
  expect(names(told)).toEqual(expected);
  const everything = told.map((failure) => `${String(failure)} ${failure.stack ?? ''}`).join();
  expect(everything).not.toContain(SECRET);
  expect(everything).not.toContain('person@example.test');
});

it('goes on with the refresh after the failure', async () => {
  const { browser, server } = setup();
  const client = await signIn(browser.tab());
  const { refresh } = server;
  server.refresh = wrongShape;
  await expect(client.getAccessToken({ forceRefresh: true })).rejects.toMatchObject({
    code: 'invalid_token_response',
  });
  server.refresh = refresh;
  await expect(client.getAccessToken({ forceRefresh: true })).resolves.toMatch(/signature-two$/u);
});

it.each([
  ['an answer of the wrong shape', wrongShape, ['OidcError invalid_token_response']],
  ['a login page', loginPage, []],
])('tells about a code exchange that ends with %s', async (_what, answer, expected) => {
  const { browser, server } = setup();
  const tab = browser.tab();
  const client = new BrowserSessionClient(CONFIG, tab.environment);
  const told = follow(client);
  await returnFromLogin(tab, client);
  server.exchange = answer;
  await expect(client.handleCallback()).rejects.toMatchObject({ code: 'invalid_token_response' });
  expect(names(told)).toEqual(expected);
});

it.each([
  [
    'an answer of the wrong shape',
    () => jsonResponse({}),
    ['OidcError invalid_discovery_document'],
  ],
  ['another issuer', () => discoveryResponse(), ['OidcError issuer_mismatch']],
  ['a login page', loginPage, []],
  ['no network', offline, []],
  ['an outage', () => new Response('{}', { status: 503 }), []],
])('tells about a provider discovery with %s at most once', async (_what, answer, expected) => {
  const { browser, server } = setup();
  const { fetch } = server;
  server.fetch = async (input, init) =>
    requestUrl(input).endsWith(DISCOVERY) ? answer() : fetch(input, init);
  const { environment } = browser.tab();
  const config = { ...CONFIG, issuer: 'https://identity.example.test/other' };
  for (const client of [
    new BrowserSessionClient(config, environment),
    new OidcClient(config, environment),
  ]) {
    const told = follow(client);
    await expect(client.login()).rejects.toMatchObject({ name: 'OidcError' });
    await expect(client.login()).rejects.toMatchObject({ name: 'OidcError' });
    expect(names(told)).toEqual(expected);
  }
});
