import { expect, it } from 'vitest';

import { BrowserSessionClient, OidcClient } from './index.js';
import { discoveryResponse, jsonResponse, requestUrl } from './test-support/browser-session.js';
import { CONFIG, returnFromLogin, setup, signIn } from './test-support/session-backend.js';

const SECRET = 'token-secret';
const DISCOVERY = '/.well-known/openid-configuration';
const loginPage = () => new Response('<html>Sign in</html>');
const wrongShape = () => jsonResponse({ accessToken: SECRET, subject: 'person@example.test' });
const refusal = (status: number) => () => jsonResponse({ error: SECRET }, status);
const page = (status: number) => () => new Response(`<html>${SECRET}</html>`, { status });
const nothing = (status: number) => () => new Response(null, { status });
const ended = (code: string) => () =>
  jsonResponse({ error: { code, message: SECRET, requestId: SECRET, details: {} } }, 401);
const interrupted = (status: number) => () => {
  const body = new ReadableStream({
    start(controller) {
      controller.error(new TypeError('network error'));
    },
  });
  return new Response(body, { status });
};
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
  ['a refused origin', refusal(403), ['OidcError refresh_failed 403']],
  ['a wrong address of the API', refusal(404), ['OidcError refresh_failed 404']],
  ['a firewall', page(403), ['OidcError refresh_failed 403 not_json']],
  ['an empty answer', nothing(404), ['OidcError refresh_failed 404 not_json']],
  ['a proxy that limits the calls', page(429), []],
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

it.each([
  ['the end of the session', ended('session_expired'), 'refresh_rejected', []],
  ['an erased profile', ended('profile_erased'), 'profile_erased', []],
  ['an answer that got lost halfway', interrupted(401), 'refresh_rejected', []],
  ['a gateway', refusal(401), 'refresh_rejected', ['OidcError refresh_failed 401']],
  [
    'another part of the API',
    ended('unauthenticated'),
    'refresh_rejected',
    ['OidcError refresh_failed 401'],
  ],
  ['a proxy', page(401), 'refresh_rejected', ['OidcError refresh_failed 401 not_json']],
  ['nothing', nothing(401), 'refresh_rejected', ['OidcError refresh_failed 401 not_json']],
])('signs out after a 401 and tells unless it is %s', async (_what, answer, reason, expected) => {
  const { browser, server } = setup();
  const client = await signIn(browser.tab());
  const told = follow(client);
  const reasons: string[] = [];
  client.onSessionExpired((event) => reasons.push(event.reason));
  server.refresh = answer;
  await expect(client.getAccessToken({ forceRefresh: true })).resolves.toBeUndefined();
  expect(reasons).toEqual([reason]);
  expect(names(told)).toEqual(expected);
  expect(told.map(({ stack }) => stack).join()).not.toContain(SECRET);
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
  ['a refused origin', refusal(403), 403, ['OidcError token_exchange_failed 403']],
  ['a refused code', refusal(400), 400, ['OidcError token_exchange_failed 400']],
  ['a proxy', page(400), 400, ['OidcError token_exchange_failed 400 not_json']],
  ['a gateway', refusal(401), 401, ['OidcError token_exchange_failed 401']],
  ['a firewall', page(403), 403, ['OidcError token_exchange_failed 403 not_json']],
  ['an outage', page(503), 503, []],
])('tells about a code exchange that %s stops', async (_what, answer, status, expected) => {
  const { browser, server } = setup();
  const tab = browser.tab();
  const client = new BrowserSessionClient(CONFIG, tab.environment);
  const told = follow(client);
  await returnFromLogin(tab, client);
  server.exchange = answer;
  const refused = { code: 'token_exchange_failed', status, retryable: false };
  await expect(client.handleCallback()).rejects.toMatchObject(refused);
  expect(names(told)).toEqual(expected);
});

it.each([
  ['a refused origin', refusal(403), 403, ['OidcError logout_failed 403']],
  ['a firewall', page(403), 403, ['OidcError logout_failed 403 not_json']],
  ['a session that is gone', ended('session_expired'), 401, []],
  ['a gateway', refusal(401), 401, ['OidcError logout_failed 401']],
])('tells about a sign-out that %s stops', async (_what, answer, status, expected) => {
  const { browser, server } = setup();
  const client = await signIn(browser.tab());
  const told = follow(client);
  server.logout = answer;
  const refused = { code: 'logout_failed', status, retryable: false };
  await expect(client.logout()).rejects.toMatchObject(refused);
  expect(names(told)).toEqual(expected);
  expect(client.hasSession()).toBe(true);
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
  ['a wrong issuer', refusal(404), ['OidcError discovery_failed 404']],
  ['a firewall', page(403), ['OidcError discovery_failed 403 not_json']],
  ['a wrong path', nothing(404), ['OidcError discovery_failed 404 not_json']],
  ['a proxy that wants a password', page(401), ['OidcError discovery_failed 401 not_json']],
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

it.each([
  ['no page', () => jsonResponse({}), ['OidcError invalid_logout_response']],
  [
    'a page that is no web address',
    () => jsonResponse({ endSessionUrl: `javascript:${SECRET}` }),
    ['OidcError invalid_logout_response'],
  ],
  ['a login page', loginPage, []],
  ['no content', () => new Response(null, { status: 204 }), []],
])('signs out and tells about an answer with %s', async (_what, answer, expected) => {
  const { browser, server } = setup();
  const client = await signIn(browser.tab());
  const told = follow(client);
  server.logout = answer;
  await expect(client.logout()).resolves.toBe(false);
  expect(client.hasSession()).toBe(false);
  expect(names(told)).toEqual(expected);
});
