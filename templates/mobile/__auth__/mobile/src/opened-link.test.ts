import { Linking, Platform } from 'react-native';

import { redirectSystemPath } from '../app/+native-intent';
import {
  consumeOpenedLink,
  dropLinkOfEndedSession,
  endOpenedLink,
  getOpenedLink,
} from './opened-link';
import { OIDC_REDIRECT_PATH, PRODUCT_NAME } from './product';
import { registerSignInRedirector } from './sign-in/redirect-hook';

const initialUrl = jest.fn<Promise<string | null>, []>();

beforeEach(() => {
  jest.replaceProperty(Platform, 'OS', 'android');
  initialUrl.mockResolvedValue(null);
  jest.spyOn(Linking, 'getInitialURL').mockImplementation(initialUrl);
  consumeOpenedLink();
});

afterEach(() => {
  registerSignInRedirector(undefined);
  jest.restoreAllMocks();
});

it.each([
  [`${PRODUCT_NAME}://workspace/items`, '/workspace/items', ''],
  [`${PRODUCT_NAME}:///workspace/items/`, '/workspace/items', ''],
  ['/workspace/items', '/workspace/items', ''],
  ['https://app.example.test/settings#top', '/settings', ''],
  [
    `${PRODUCT_NAME}://settings?code=one%2Btime&next=a?b#secret`,
    '/settings',
    '?code=one%2Btime&next=a?b',
  ],
  [`${PRODUCT_NAME}://settings#access_token=secret?code=one`, '/settings', ''],
])('keeps the route and the query of %s, not its fragment', (path, route, query) => {
  redirectSystemPath({ path, initial: true });
  expect(getOpenedLink()).toEqual({ route, href: `${route}${query}`, missed: false });
});

it.each([
  `${PRODUCT_NAME}://`,
  `${PRODUCT_NAME}://${OIDC_REDIRECT_PATH}?code=authorization-code`,
  `${PRODUCT_NAME}://qa-session-bootstrap#access_token=secret`,
  `${PRODUCT_NAME}://missing`,
  `${PRODUCT_NAME}:////evil.example`,
  'another-product://settings',
])('keeps nothing of %s', (path) => {
  redirectSystemPath({ path, initial: true });
  expect(getOpenedLink()).toBeNull();
});

it('keeps nothing of a link that the sign-in client takes', async () => {
  const path = `${PRODUCT_NAME}://settings?ticket=secret`;
  registerSignInRedirector((link) => (link === path ? '/' : undefined));
  redirectSystemPath({ path, initial: true });
  expect(getOpenedLink()).toBeNull();

  initialUrl.mockResolvedValue(path);
  redirectSystemPath({ path: `${PRODUCT_NAME}:///`, initial: true });
  await new Promise(setImmediate);
  expect(initialUrl).toHaveBeenCalledTimes(1);
  expect(getOpenedLink()).toBeNull();
});

it('keeps a link that the running app receives, until a newer one comes', () => {
  redirectSystemPath({ path: `${PRODUCT_NAME}://settings?code=one`, initial: false });
  expect(getOpenedLink()).toEqual({
    route: '/settings',
    href: '/settings?code=one',
    missed: false,
  });
  redirectSystemPath({ path: `${PRODUCT_NAME}://profile`, initial: false });
  expect(getOpenedLink()).toEqual({ route: '/profile', href: '/profile', missed: false });
});

it.each([
  `${PRODUCT_NAME}://${OIDC_REDIRECT_PATH}?code=authorization-code`,
  `${PRODUCT_NAME}://missing`,
])('keeps the link from before when the running app receives %s', (path) => {
  redirectSystemPath({ path: `${PRODUCT_NAME}://settings`, initial: false });
  redirectSystemPath({ path, initial: false });
  expect(getOpenedLink()).toEqual({ route: '/settings', href: '/settings', missed: false });
});

const OIDC_CALLBACK = `${PRODUCT_NAME}://${OIDC_REDIRECT_PATH}?code=authorization-code`;
{% if context.auth_clerk %}const callbacks = [
  OIDC_CALLBACK,
  'clerk://dev.baukit.app.hosted-callback?created_session_id=session',
  `${PRODUCT_NAME}://sso-callback?created_session_id=session`,
  `${PRODUCT_NAME}://oauth-native-callback?created_session_id=session`,
];
{% else %}const callbacks = [OIDC_CALLBACK];
{% endif %}it.each(callbacks)('opens a start link that Android repeats after the callback %s', (path) => {
  const link = `${PRODUCT_NAME}://settings?code=before-callback`;
  redirectSystemPath({ path: link, initial: true });
  redirectSystemPath({ path, initial: false });
  redirectSystemPath({ path: link, initial: true });
  expect(getOpenedLink()?.href).toBe('/settings?code=before-callback');
});

it('keeps nothing on the web', () => {
  jest.replaceProperty(Platform, 'OS', 'web');
  redirectSystemPath({ path: '/settings', initial: true });
  redirectSystemPath({ path: '/settings', initial: false });
  expect(getOpenedLink()).toBeNull();
});

it('takes a link with a new code for a new link, and the same link for the one of the last session', () => {
  const link = `${PRODUCT_NAME}://settings?code=one`;
  redirectSystemPath({ path: link, initial: true });
  endOpenedLink();
  redirectSystemPath({ path: link, initial: true });
  expect(getOpenedLink()).toBeNull();
  redirectSystemPath({ path: `${PRODUCT_NAME}://settings?code=two`, initial: true });
  expect(getOpenedLink()?.href).toBe('/settings?code=two');
});

it.each([
  ['opens a new link', 'two', '/settings?code=two'],
  ['drops the link of that session', 'one', undefined],
])('%s that Android reports late after a session ended unseen', async (_name, code, href) => {
  redirectSystemPath({ path: `${PRODUCT_NAME}://settings?code=one`, initial: true });
  consumeOpenedLink();

  initialUrl.mockResolvedValue(`${PRODUCT_NAME}://settings?code=${code}`);
  redirectSystemPath({ path: `${PRODUCT_NAME}:///`, initial: true });
  dropLinkOfEndedSession();
  await new Promise(setImmediate);
  expect(getOpenedLink()?.href).toBe(href);
});

it('keeps a link that the app received before it knew that the session had ended', () => {
  redirectSystemPath({ path: `${PRODUCT_NAME}://settings?code=three`, initial: true });
  consumeOpenedLink();
  redirectSystemPath({ path: `${PRODUCT_NAME}://profile`, initial: false });
  dropLinkOfEndedSession();
  expect(getOpenedLink()?.href).toBe('/profile');
});

it('drops a link that Android still has to report when the session ends', async () => {
  redirectSystemPath({ path: `${PRODUCT_NAME}://settings?code=one`, initial: true });
  initialUrl.mockResolvedValue(`${PRODUCT_NAME}://settings?code=two`);
  redirectSystemPath({ path: `${PRODUCT_NAME}:///`, initial: true });
  endOpenedLink();
  await new Promise(setImmediate);
  expect(getOpenedLink()).toBeNull();
});
