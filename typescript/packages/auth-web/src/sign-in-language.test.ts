import { expect, it, vi } from 'vitest';

import { BrowserSessionClient } from './index.js';
import { FAST_POLLING, required, type Tab } from './test-support/browser-session.js';
import { CONFIG, setup } from './test-support/session-backend.js';

function load(tab: Tab, locale: () => string | undefined): BrowserSessionClient {
  return new BrowserSessionClient({ ...CONFIG, locale }, tab.environment);
}

function request(tab: Tab): URLSearchParams {
  return new URL(required(tab.navigations.at(-1))).searchParams;
}

it('asks for the sign-in page in the language that the app shows at that moment', async () => {
  const tab = setup().browser.tab();
  let language = 'en';
  const client = load(tab, () => language);

  await client.login();
  expect(request(tab).get('ui_locales')).toBe('en');

  language = 'de';
  await client.login();
  expect(request(tab).get('ui_locales')).toBe('de');
});

it('opens the registration form in the language of the app', async () => {
  const tab = setup().browser.tab();
  await load(tab, () => 'de').login({ entry: 'register' });
  const state = required(request(tab).get('state'));
  tab.setCurrentUrl(`${CONFIG.redirectUri}?state=${state}&error=login_required`);

  void load(tab, () => 'de').handleCallback();

  await vi.waitFor(() => {
    expect(request(tab).get('prompt')).toBe('create');
  }, FAST_POLLING);
  expect(request(tab).get('ui_locales')).toBe('de');
});

it.each([
  { name: 'is unknown', locale: () => undefined },
  { name: 'is no language tag', locale: () => 'de_DE&prompt=none' },
  {
    name: 'cannot be read',
    locale: () => {
      throw new Error('the catalogs are not loaded');
    },
  },
])('signs in without a language when it $name', async ({ locale }) => {
  const tab = setup().browser.tab();

  await load(tab, locale).login();

  expect(request(tab).get('client_id')).toBe(CONFIG.clientId);
  expect(request(tab).has('ui_locales')).toBe(false);
  expect(request(tab).has('prompt')).toBe(false);
});
