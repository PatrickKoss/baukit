import { Linking, Platform } from 'react-native';

import { redirectSystemPath } from '../app/+native-intent';
import { forgetOpenedLink, getOpenedLink } from './opened-link';
import { OIDC_REDIRECT_PATH, PRODUCT_NAME } from './product';
import { registerSignInRedirector } from './sign-in/redirect-hook';

const initialUrl = jest.fn<Promise<string | null>, []>();

beforeEach(() => {
  jest.replaceProperty(Platform, 'OS', 'android');
  initialUrl.mockResolvedValue(null);
  jest.spyOn(Linking, 'getInitialURL').mockImplementation(initialUrl);
  forgetOpenedLink();
});

afterEach(() => {
  registerSignInRedirector(undefined);
  jest.restoreAllMocks();
});

it.each([
  [`${PRODUCT_NAME}://workspace/items`, '/workspace/items'],
  [`${PRODUCT_NAME}:///workspace/items/`, '/workspace/items'],
  ['/workspace/items', '/workspace/items'],
  ['https://app.example.test/settings#top', '/settings'],
  [`${PRODUCT_NAME}://settings?access_token=secret`, '/settings'],
])('keeps the route of %s without its query', (path, route) => {
  redirectSystemPath({ path, initial: true });
  expect(getOpenedLink()).toEqual({ route, missed: false });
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

it('keeps nothing of a link that a running app receives', () => {
  redirectSystemPath({ path: `${PRODUCT_NAME}://settings`, initial: false });
  expect(getOpenedLink()).toBeNull();
});
