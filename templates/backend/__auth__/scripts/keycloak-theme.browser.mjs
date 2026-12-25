import assert from 'node:assert/strict';
import { createRequire } from 'node:module';

import { focusRingProblemsInEachLook } from './keycloak-theme-focus.mjs';
import {
  formalGermanTexts,
  playwrightEntry,
  redirectAddress,
  requiredFieldProblems,
  requireOverlayTheme,
  unknownTextKeys,
} from './keycloak-theme-product.mjs';
import {
  authenticateAdministrator,
  baseUrl,
  clientId,
  createBrowserFlow,
  loginThemeTexts,
  realm,
  realmName,
  requiredEnvironment,
  unlockTestUser,
  updateRealm,
  webClient,
  withBrowserFlow,
} from './keycloak-theme-realm.mjs';
import {
  expectedRegistrationFields,
  registrationControls,
} from './keycloak-theme-registration.mjs';

const productRoot = new URL('../', import.meta.url);
const { chromium } = createRequire(import.meta.url)(playwrightEntry(productRoot));
requireOverlayTheme(productRoot);

const loginTheme = process.env.KEYCLOAK_LOGIN_THEME ?? 'baukit-accessible';
const testUsername = requiredEnvironment('KEYCLOAK_TEST_USERNAME');
const testPassword = requiredEnvironment('KEYCLOAK_TEST_PASSWORD');
const PHONE = { width: 360, height: 740 };
const TRY_ANOTHER_WAY_GAP = 16;
const OLDER_KEYCLOAK = '26.7.5';
const CHROMIUM_LAUNCH_ARGS = [
  '--disable-dev-shm-usage',
  '--disable-gpu',
  '--disable-background-networking',
  '--disable-background-timer-throttling',
  '--disable-renderer-backgrounding',
  '--disable-component-update',
  '--disable-extensions',
  '--disable-sync',
  '--metrics-recording-only',
  '--no-first-run',
  '--js-flags=--max-old-space-size=512',
];

function authorizationUrl(registration = false, locale = null) {
  const endpoint = registration ? 'registrations' : 'auth';
  const url = new URL(
    `${baseUrl}/realms/${encodeURIComponent(realmName)}/protocol/openid-connect/${endpoint}`,
  );
  url.searchParams.set('client_id', clientId);
  url.searchParams.set('redirect_uri', redirectUri);
  url.searchParams.set('response_type', 'code');
  url.searchParams.set('scope', 'openid');
  url.searchParams.set('code_challenge', 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA');
  url.searchParams.set('code_challenge_method', 'S256');
  url.searchParams.set('prompt', 'login');
  if (locale) url.searchParams.set('ui_locales', locale);
  return url.href;
}

async function openLogin(page) {
  await page.goto(authorizationUrl());
  await page.locator('#kc-form-login').waitFor();
  assert.equal(
    await page.locator('#kc-form-login').getAttribute('data-baukit-accessibility-initialized'),
    'true',
  );
}

async function submitCredentials(page) {
  const answer = page.waitForResponse(
    (response) =>
      response.request().method() === 'POST' &&
      response.url().includes('/login-actions/authenticate'),
  );
  const nextPage = page.waitForEvent('load');
  await page.locator('#kc-login').click();
  await Promise.all([answer, nextPage]);
}

async function describedElementsExist(page, selector) {
  return page.locator(selector).evaluateAll((controls) =>
    controls.every((control) =>
      (control.getAttribute('aria-describedby') ?? '')
        .split(/\s+/u)
        .filter(Boolean)
        .every((id) => document.getElementById(id) !== null),
    ),
  );
}

async function testEmptyLogin(page) {
  await page.context().clearCookies();
  await openLogin(page);
  await page.locator('#kc-login').click();
  const username = page.locator('#username');
  const password = page.locator('#password');
  for (const control of [username, password]) {
    await assert.doesNotReject(() => control.waitFor());
    assert.equal(await control.getAttribute('required'), '');
    assert.equal(await control.getAttribute('aria-required'), 'true');
    assert.equal(await control.getAttribute('aria-invalid'), 'true');
  }
  assert.equal(await page.locator('[data-baukit-client-error]').count(), 2);
  assert.equal(await describedElementsExist(page, '#username, #password'), true);
  for (const error of await page.locator('[data-baukit-client-error]').all()) {
    assert.equal(await error.getAttribute('role'), 'alert');
    assert.equal(await error.getAttribute('aria-live'), 'assertive');
    assert.notEqual((await error.textContent())?.trim(), '');
  }
  assert.equal(await page.evaluate(() => document.activeElement?.id), 'username');
  console.log('PASS empty login');
}

async function testRecoveryAndValidPost(page) {
  await page.context().clearCookies();
  await openLogin(page);
  await page.locator('#username').evaluate((control) => {
    const help = document.createElement('span');
    help.id = 'pre-existing-help';
    document.body.append(help);
    control.setAttribute('aria-describedby', 'pre-existing-help');
  });
  await page.locator('#kc-login').click();
  await page.locator('#username').fill(testUsername);
  assert.equal(await page.locator('#baukit-client-error-username').count(), 0);
  assert.equal(await page.locator('#baukit-client-error-password').count(), 1);
  assert.match(
    await page.locator('#username').getAttribute('aria-describedby'),
    /pre-existing-help/u,
  );

  let posts = 0;
  page.on('request', (request) => {
    if (request.method() === 'POST' && request.url().includes('/login-actions/authenticate'))
      posts += 1;
  });
  await page.route(`${redirectUri}**`, (route) =>
    route.fulfill({
      status: 200,
      contentType: 'text/html',
      body: '<title>redirect target</title>',
    }),
  );
  await page.locator('#password').fill(testPassword);
  const post = page.waitForRequest(
    (request) =>
      request.method() === 'POST' && request.url().includes('/login-actions/authenticate'),
  );
  await page.locator('#kc-login').click({ noWaitAfter: true });
  await post;
  assert.equal(posts, 1);
  console.log('PASS recovery and valid post');
}

async function testServerCredentialError(page) {
  await page.context().clearCookies();
  await openLogin(page);
  await page.locator('#username').fill(testUsername);
  await page.locator('#password').fill(`${testPassword}-wrong`);
  await submitCredentials(page);

  const fieldError = page.locator('[id^="input-error-"][role="alert"]');
  if ((await fieldError.count()) > 0) {
    const controlId = (await fieldError.first().getAttribute('id')).replace(/^input-error-/u, '');
    const control = page.locator(`#${controlId}`);
    assert.equal(await control.getAttribute('aria-invalid'), 'true');
    assert.match(
      await control.getAttribute('aria-describedby'),
      new RegExp(`input-error-${controlId}`, 'u'),
    );
    assert.equal(await page.evaluate(() => document.activeElement?.id), controlId);
    await control.fill('');
    await page.locator('#kc-login').click();
    await control.fill(testUsername);
    assert.equal(await fieldError.first().count(), 1);
    assert.match(
      await control.getAttribute('aria-describedby'),
      new RegExp(`input-error-${controlId}`, 'u'),
    );
    assert.equal(await control.getAttribute('aria-invalid'), 'true');
    assert.equal(await page.locator('#baukit-client-error-password').count(), 1);
  } else {
    const alert = page.locator('[role="alert"][aria-live="assertive"]').first();
    await alert.waitFor();
    assert.equal(await alert.getAttribute('tabindex'), '-1');
    assert.equal(await alert.evaluate((element) => document.activeElement === element), true);
  }
  console.log('PASS server credential error');
}

async function testEmptyRegistration(page, verifyEmail) {
  await updateRealm({ registrationAllowed: true, verifyEmail });
  await page.context().clearCookies();
  await page.goto(authorizationUrl(true));
  const registration = page.locator('#kc-register-form');
  await registration.waitFor();
  const controls = await registrationControls(registration);
  assert.deepEqual(requiredFieldProblems(await expectedRegistrationFields(client), controls), []);
  const required = controls.filter((control) => control.required);
  await registration.locator('[type="submit"]').click();
  assert.equal(await page.locator('[data-baukit-client-error]').count(), required.length);
  assert.equal(await describedElementsExist(page, '#kc-register-form [required]'), true);
  assert.equal(await page.evaluate(() => document.activeElement?.name), required[0].name);
  for (const { name } of required) {
    const control = registration.locator(`[name="${name}"]`).first();
    assert.equal(await control.getAttribute('aria-invalid'), 'true', name);
  }
  console.log(`PASS empty registration with verifyEmail ${verifyEmail ? 'on' : 'off'}`);
}

async function testConditionalWebAuthn(page) {
  await updateRealm({ webAuthnPolicyPasswordlessPasskeysEnabled: true });
  await page.context().clearCookies();
  await openLogin(page);
  const username = page.locator('#username');
  assert.equal(await username.getAttribute('autocomplete'), 'username webauthn');
  await page.locator('#kc-login').click();
  assert.equal(await page.locator('[data-baukit-client-error]').count(), 2);
  assert.equal(await username.getAttribute('autocomplete'), 'username webauthn');
  console.log('PASS conditional WebAuthn login');
}

async function testUsernameHidden(page, originalBrowserFlow) {
  const flow = await createBrowserFlow('split-browser', 'REQUIRED', [
    'auth-username-form',
    'auth-password-form',
  ]);
  await withBrowserFlow(flow, originalBrowserFlow, async () => {
    await page.context().clearCookies();
    await openLogin(page);
    assert.equal(await page.locator('#username').count(), 1);
    assert.equal(await page.locator('#password').count(), 0);
    await page.locator('#username').fill(testUsername);
    await submitCredentials(page);
    assert.equal(await page.locator('#username').count(), 0);
    assert.equal(await page.locator('#password').getAttribute('autocomplete'), 'current-password');
    await page.locator('#kc-login').click();
    assert.equal(await page.locator('[data-baukit-client-error]').count(), 1);
    assert.equal(await page.evaluate(() => document.activeElement?.id), 'password');
  });
  console.log('PASS username-hidden login');
}

async function testTryAnotherWay(page, originalBrowserFlow) {
  const flow = await createBrowserFlow('two-ways', 'ALTERNATIVE', [
    'auth-username-password-form',
    'auth-username-form',
  ]);
  await withBrowserFlow(flow, originalBrowserFlow, async () => {
    await updateRealm({ webAuthnPolicyPasswordlessPasskeysEnabled: false });
    await page.setViewportSize(PHONE);
    await page.context().clearCookies();
    await openLogin(page);
    const button = await page.locator('#kc-login').boundingBox();
    const link = await page.locator('#try-another-way').boundingBox();
    assert.equal(Math.round(link.y - (button.y + button.height)), TRY_ANOTHER_WAY_GAP);
  });
  console.log('PASS gap above "Try another way"');
}

async function recordRolesOfServerErrors(page) {
  await page.addInitScript(() => {
    globalThis.recordedRoles = [];
    new MutationObserver((records) => {
      for (const { target } of records) {
        if (target.id.startsWith('input-error-')) {
          globalThis.recordedRoles.push(target.getAttribute('role'));
        }
      }
    }).observe(document, { attributes: true, attributeFilter: ['role'], subtree: true });
  });
}

async function testServerErrorBeforeModuleScripts(page) {
  await page.context().clearCookies();
  await openLogin(page);
  await recordRolesOfServerErrors(page);
  const arrival = Promise.withResolvers();
  await page.route('**/passwordVisibility.js*', async (route) => {
    await arrival.promise;
    await route.continue();
  });
  await page.locator('#username').fill(testUsername);
  await page.locator('#password').fill(`${testPassword}-wrong`);
  await page.locator('#kc-login').click({ noWaitAfter: true });
  await page.locator('#input-error-username[role="alert"]').waitFor();
  assert.equal(await page.evaluate(() => document.readyState), 'interactive');

  await page.locator('#password').pressSequentially('typed');
  arrival.resolve();
  await page.waitForLoadState('load');
  assert.equal(await page.evaluate(() => document.activeElement?.id), 'password');
  assert.equal(await page.locator('#password').inputValue(), 'typed');
  assert.deepEqual(await page.evaluate(() => globalThis.recordedRoles), ['alert']);
  console.log('PASS server error before the module scripts');
}

async function errorColor(page, error) {
  return page
    .locator(`${error} .kc-feedback-text`)
    .evaluate((element) => getComputedStyle(element).color);
}

async function assertClientErrorLooksLikeServerError(page) {
  const clientError = await errorColor(page, '#baukit-client-error-username');
  const label = page.locator('label[for="username"]');
  assert.notEqual(clientError, await label.evaluate((element) => getComputedStyle(element).color));
  await page.locator('#username').fill(testUsername);
  await page.locator('#password').fill(`${testPassword}-wrong`);
  await submitCredentials(page);
  assert.equal(clientError, await errorColor(page, '#input-error-username'));
}

async function testFocusRings(page) {
  await updateRealm({
    defaultLocale: 'en',
    internationalizationEnabled: true,
    registrationAllowed: true,
    rememberMe: true,
    resetPasswordAllowed: true,
    supportedLocales: ['en', 'de'],
    verifyEmail: false,
  });
  const problems = await focusRingProblemsInEachLook(
    page,
    ['#kc-form-login', '#kc-register-form'],
    async (form) => {
      await page.context().clearCookies();
      await page.goto(authorizationUrl(form === '#kc-register-form', 'en'));
      await page.locator(form).waitFor();
    },
  );
  assert.deepEqual(problems, []);
  console.log('PASS one focus ring on each control, visible in forced colors');
}

async function testChildOverlay(page) {
  await updateRealm({
    loginTheme: 'baukit-accessible-test',
    internationalizationEnabled: true,
    supportedLocales: ['en', 'de'],
    defaultLocale: 'en',
  });
  await page.context().clearCookies();
  await page.goto(authorizationUrl(false, 'en'));
  await page.locator('#kc-form-login').waitFor();
  await assert.doesNotReject(() =>
    page.getByRole('heading', { name: 'Neutral overlay sign in' }).waitFor(),
  );
  assert.equal(
    await page.evaluate(() =>
      getComputedStyle(document.documentElement)
        .getPropertyValue('--baukit-accessible-test-overlay')
        .trim(),
    ),
    'loaded',
  );
  await page.locator('#kc-login').click();
  assert.equal(await page.locator('[data-baukit-client-error]').count(), 2);
  await assertClientErrorLooksLikeServerError(page);
  console.log('PASS child overlay with internationalization');
}

async function testGermanTexts(page) {
  await updateRealm({
    loginTheme: 'baukit-accessible',
    internationalizationEnabled: true,
    supportedLocales: ['en', 'de'],
    defaultLocale: 'en',
  });
  const ours = await loginThemeTexts('baukit-accessible', 'de');
  const keycloaks = await loginThemeTexts('keycloak.v2', 'de');
  assert.notDeepEqual(formalGermanTexts(keycloaks), []);
  assert.deepEqual(formalGermanTexts(ours), []);
  if (process.env.KEYCLOAK_VERSION !== OLDER_KEYCLOAK) {
    assert.deepEqual(unknownTextKeys(ours, keycloaks), []);
  }

  for (const [locale, heading, menu] of [
    ['de', 'Bei deinem Konto anmelden', 'Sprachen'],
    ['en', 'Sign in to your account', 'Languages'],
  ]) {
    await page.context().clearCookies();
    await page.goto(authorizationUrl(false, locale));
    await page.getByRole('heading', { name: heading, exact: true }).waitFor();
    await page.getByRole('combobox', { name: menu, exact: true }).waitFor();
  }
  console.log('PASS informal German texts and the name of the language menu');
}

async function assertPinnedDarkAppearance(page) {
  await page.waitForLoadState('load');
  assert.deepEqual(
    await page.evaluate(() => ({
      dark: document.documentElement.classList.contains('pf-v5-theme-dark'),
      theme: document.documentElement.dataset.baukitTheme,
      colorScheme: getComputedStyle(document.documentElement).colorScheme,
      primary: getComputedStyle(document.documentElement)
        .getPropertyValue('--baukit-auth-primary')
        .trim(),
    })),
    { dark: true, theme: 'dark', colorScheme: 'dark', primary: '#1E1B4B' },
  );
}

async function testAppearanceState(page) {
  await page.emulateMedia({ colorScheme: 'light' });
  await page.context().clearCookies();
  const url = new URL(authorizationUrl());
  url.searchParams.set('state', `ap1.d.1E1B4B.FFE066.${'ab'.repeat(32)}`);
  await page.goto(url.href);
  await page.locator('#kc-form-login').waitFor();
  await assertPinnedDarkAppearance(page);
  await page.locator('#username').fill(testUsername);
  await page.locator('#password').fill('wrong-password');
  await submitCredentials(page);
  assert.match(page.url(), /client_data=/u);
  await assertPinnedDarkAppearance(page);
  console.log('PASS appearance state');
}

await authenticateAdministrator();
const client = await webClient();
const redirectUri = redirectAddress(client);
const originalRealm = await realm();
assert.equal(originalRealm.loginTheme, loginTheme);
const browser = await chromium.launch({ args: CHROMIUM_LAUNCH_ARGS });
let browserClosed = false;
async function closeBrowser() {
  if (browserClosed) return;
  browserClosed = true;
  await browser.close().catch(() => undefined);
}
for (const [signal, status] of [
  ['SIGINT', 130],
  ['SIGTERM', 143],
]) {
  process.once(signal, () => {
    void Promise.race([
      closeBrowser(),
      new Promise((resolve) => setTimeout(resolve, 3_000)),
    ]).finally(() => {
      process.exit(status);
    });
  });
}
try {
  for (const browserTest of [
    testEmptyLogin,
    testRecoveryAndValidPost,
    testServerCredentialError,
    testServerErrorBeforeModuleScripts,
    (page) => testEmptyRegistration(page, true),
    (page) => testEmptyRegistration(page, false),
    testConditionalWebAuthn,
    (page) => testUsernameHidden(page, originalRealm.browserFlow),
    (page) => testTryAnotherWay(page, originalRealm.browserFlow),
    testAppearanceState,
    testFocusRings,
    testChildOverlay,
    testGermanTexts,
  ]) {
    const page = await browser.newPage();
    try {
      await unlockTestUser();
      await browserTest(page);
    } finally {
      await page.close();
    }
  }
} finally {
  await updateRealm({
    browserFlow: originalRealm.browserFlow,
    defaultLocale: originalRealm.defaultLocale,
    internationalizationEnabled: originalRealm.internationalizationEnabled,
    loginTheme: originalRealm.loginTheme,
    registrationAllowed: originalRealm.registrationAllowed,
    rememberMe: originalRealm.rememberMe,
    resetPasswordAllowed: originalRealm.resetPasswordAllowed,
    supportedLocales: originalRealm.supportedLocales,
    verifyEmail: originalRealm.verifyEmail,
    webAuthnPolicyPasswordlessPasskeysEnabled:
      originalRealm.webAuthnPolicyPasswordlessPasskeysEnabled,
  });
  await closeBrowser();
}
