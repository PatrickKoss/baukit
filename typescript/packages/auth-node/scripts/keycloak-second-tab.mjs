import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { text } from 'node:stream/consumers';

import { chromium } from '@playwright/test';

const KEYCLOAK = required('BAUKIT_KEYCLOAK_URL');
const MAILBOX = required('BAUKIT_MAILBOX_URL');
const APP = 'http://localhost:4173/';
const PACKAGES = new URL('../../', import.meta.url);
const REALM = 'baukit-second-tab';
const CLIENT_ID = 'baukit-second-tab';
const PASSWORD = 'second-tab-password';
const REALM_URL = `${KEYCLOAK}/realms/${REALM}`;
const STEP_TIMEOUT_MS = 60_000;

const PAGE = `<!doctype html><title>App</title><body data-state="busy">
<button id="sign-in">Sign in</button><button id="register">Register</button>
<button id="sign-out">Sign out</button><button id="leave">Leave the app only</button>
<button id="switch">Sign out and register</button>
<script type="importmap">${JSON.stringify({
  imports: Object.fromEntries(
    [
      ['auth-web', 'auth-web/dist/index.js'],
      ['async', 'async/dist/index.js'],
      ['type-guards', 'type-guards/dist/index.js'],
      ['api-runtime/authorization-failure', 'api-runtime/dist/authorization-failure.js'],
    ].map(([name, file]) => [`@baukit/${name}`, `/packages/${file}`]),
  ),
})}</script>
<script type="module">
import { BrowserSessionClient } from '@baukit/auth-web';
const client = new BrowserSessionClient({
  issuer: ${JSON.stringify(REALM_URL)}, clientId: ${JSON.stringify(CLIENT_ID)},
  redirectUri: ${JSON.stringify(APP)}, apiBaseUrl: ${JSON.stringify(APP)},
});
const show = (state) => { document.body.dataset.state = state; };
const press = (id, action) => { document.getElementById(id).onclick = () => {
  action().catch((cause) => { show('failed:' + (cause.code ?? cause.message)); });
}; };
press('sign-in', () => client.login());
press('register', () => client.login({ entry: 'register' }));
press('sign-out', () => client.logout());
press('leave', async () => { await client.logout({ endIdpSession: false }); show('signed-out'); });
press('switch', () => client.logout({ endIdpSession: 'always', thenLogin: { entry: 'register' } }));
try {
  show((await client.handleCallback()) || (await client.restore()) ? 'signed-in' : 'sign-in');
} catch (cause) {
  show((await client.restore()) ? 'signed-in' : 'refused:' + (cause.reason ?? cause.code));
}
</script>`;

function required(name) {
  const value = process.env[name]?.trim();
  if (!value) throw new Error(`${name} is not set.`);
  return value.replace(/\/$/u, '');
}

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

async function json(response, what) {
  assert(response.ok, `${what} answered ${String(response.status)}.`);
  return response.json();
}

const form = (values) => ({ method: 'POST', body: new URLSearchParams(values) });

async function administer(method, path, body) {
  const { access_token: token } = await json(
    await fetch(
      `${KEYCLOAK}/realms/master/protocol/openid-connect/token`,
      form({
        client_id: 'admin-cli',
        grant_type: 'password',
        username: 'admin',
        password: 'admin',
      }),
    ),
    'The admin sign-in',
  );
  const response = await fetch(`${KEYCLOAK}/admin/realms${path}`, {
    method,
    headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json' },
    body: JSON.stringify(body),
  });
  assert(response.ok, `${method} ${path} answered ${String(response.status)}.`);
}

const createRealm = () =>
  administer('POST', '', {
    realm: REALM,
    enabled: true,
    sslRequired: 'none',
    loginTheme: 'baukit-accessible',
    registrationAllowed: true,
    registrationEmailAsUsername: true,
    verifyEmail: true,
    smtpServer: { host: 'mailbox', port: '1025', from: 'sign-in@example.test' },
    clients: [
      {
        clientId: CLIENT_ID,
        publicClient: true,
        redirectUris: [APP],
        webOrigins: [new URL(APP).origin],
        attributes: {
          'pkce.code.challenge.method': 'S256',
          'post.logout.redirect.uris': '+',
        },
      },
    ],
  });

/** The app, its packages and its `/auth/session` backend, which redeems the codes at Keycloak. */
async function openBrowser(browser) {
  const context = await browser.newContext();
  context.setDefaultTimeout(STEP_TIMEOUT_MS);
  const stack = { context, session: undefined, exchanges: 0, holdDocument: undefined };
  stack.visits = [];
  context.on('request', (request) => {
    if (!request.isNavigationRequest()) return;
    const tab = context.pages().indexOf(request.frame().page());
    stack.visits.push(`tab ${String(tab)} ${request.method()} ${request.url()}`);
  });
  stack.server = createServer((request, response) => {
    answer(stack, request).then(
      ({ status = 200, type = 'application/json', body = '' }) => {
        response.writeHead(status, { 'content-type': type }).end(body);
      },
      (cause) => {
        response.writeHead(500).end(String(cause));
      },
    );
  });
  stack.server.listen(Number(new URL(APP).port), 'localhost');
  await once(stack.server, 'listening');
  return stack;
}

async function closeBrowser({ context, server }) {
  await context.close();
  server.closeAllConnections();
  server.close();
  await once(server, 'close');
}

async function answer(stack, request) {
  const url = new URL(request.url, APP);
  if (url.pathname.startsWith('/packages/')) {
    const file = new URL(url.pathname.slice('/packages/'.length), PACKAGES);
    return { type: 'text/javascript', body: await readFile(file) };
  }
  if (url.pathname.startsWith('/auth/session/')) {
    const { status, json: value } = await answerSession(stack, url.pathname, request);
    return { status, body: value === undefined ? '' : JSON.stringify(value) };
  }
  if (url.pathname !== '/') return { status: 404 };
  await stack.holdDocument?.(url);
  return { type: 'text/html', body: PAGE };
}

async function answerSession(stack, path, request) {
  const redeem = async (values) => {
    const response = await fetch(
      `${REALM_URL}/protocol/openid-connect/token`,
      form({ client_id: CLIENT_ID, ...values }),
    );
    if (!response.ok) return { status: 401, json: { code: 'unauthorized' } };
    const tokens = await response.json();
    const claims = JSON.parse(Buffer.from(tokens.id_token.split('.')[1], 'base64url').toString());
    stack.session = { refresh: tokens.refresh_token, hint: tokens.id_token, subject: claims.sub };
    return {
      json: {
        accessToken: tokens.access_token,
        expiresAt: Date.now() + tokens.expires_in * 1000,
        subject: claims.sub,
      },
    };
  };
  if (path.endsWith('/exchange')) {
    stack.exchanges += 1;
    const { code, codeVerifier, redirectUri } = JSON.parse(await text(request));
    return redeem({
      grant_type: 'authorization_code',
      code,
      code_verifier: codeVerifier,
      redirect_uri: redirectUri,
    });
  }
  if (path.endsWith('/refresh')) {
    return stack.session === undefined
      ? { status: 401, json: { code: 'unauthorized' } }
      : redeem({ grant_type: 'refresh_token', refresh_token: stack.session.refresh });
  }
  const ended = stack.session;
  stack.session = undefined;
  if (ended === undefined) return { status: 204 };
  const endSessionUrl = `${REALM_URL}/protocol/openid-connect/logout?${new URLSearchParams({
    id_token_hint: ended.hint,
    post_logout_redirect_uri: APP,
  }).toString()}`;
  return { json: { endSessionUrl } };
}

async function openApp(stack, address = APP) {
  const page = await stack.context.newPage();
  await page.goto(address);
  return page;
}

async function shownBy(page) {
  const body = page.locator('body');
  const state = (await body.getAttribute('data-state')) ?? '';
  return `${page.url()} shows: ${state} ${await body.innerText()}`;
}

async function expectState(page, expected) {
  try {
    await page.locator(`body[data-state="${expected}"]`).waitFor();
  } catch (cause) {
    throw new Error(`Expected ${expected}`, { cause });
  }
  assert(page.url() === APP, `The address still has the answer: ${page.url()}`);
}

async function mailLink(address) {
  const deadline = Date.now() + STEP_TIMEOUT_MS;
  while (Date.now() < deadline) {
    const query = new URLSearchParams({ query: `to:${address}` }).toString();
    const { messages } = await json(
      await fetch(`${MAILBOX}/api/v1/search?${query}`),
      'The mailbox',
    );
    if (messages.length > 0) {
      const mail = await json(
        await fetch(`${MAILBOX}/api/v1/message/${messages[0].ID}`),
        'The mailbox',
      );
      const link = /https?:\/\/\S+action-token\S+/u.exec(mail.Text)?.[0];
      assert(link !== undefined, 'The mail has no confirmation link.');
      return link;
    }
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
  throw new Error(`No mail arrived for ${address}.`);
}

/** Fills and sends the registration form that `page` shows, and returns the e-mail address. */
async function sendRegistration(page) {
  const address = `person-${randomBytes(6).toString('hex')}@example.test`;
  await page.locator('#firstName').waitFor();
  await page.locator('#email').fill(address);
  await page.locator('#firstName').fill('Second');
  await page.locator('#lastName').fill('Tab');
  await page.locator('[type=submit]').click();
  return address;
}

async function fillRegistration(page) {
  const address = await sendRegistration(page);
  return { address, link: await mailLink(address) };
}

/** Opens the link of the mail in a new tab, where Keycloak asks for the password of the new account. */
async function confirmMail(stack, link) {
  const mail = await openApp(stack, link);
  await mail.locator('#password-new').fill(PASSWORD);
  await mail.locator('#password-confirm').fill(PASSWORD);
  await mail.locator('[type=submit]').first().click();
  return mail;
}

async function register(stack) {
  const waiting = await openApp(stack);
  await expectState(waiting, 'sign-in');
  await waiting.locator('#register').click();
  return { waiting, ...(await fillRegistration(waiting)) };
}

async function mailInNewTab(stack) {
  const { waiting, link } = await register(stack);
  const mail = await confirmMail(stack, link);
  await expectState(mail, 'sign-in');
  await expectState(waiting, 'signed-in');
  assert(stack.exchanges === 1, 'The code of the mail tab was used.');

  await mail.locator('#sign-in').click();
  await expectState(mail, 'signed-in');
  await mail.reload();
  await expectState(mail, 'signed-in');
}

async function bothAtOnce(stack) {
  const { waiting, link } = await register(stack);
  const firstAnswer = Promise.withResolvers();
  const mailTabLeft = Promise.withResolvers();
  const bothArrived = Promise.withResolvers();
  let arrived = -1;
  stack.holdDocument = async (url) => {
    if (url.searchParams.has('error')) {
      firstAnswer.resolve();
      await mailTabLeft.promise;
    }
    if (arrived < 0 || !url.searchParams.has('code')) return;
    arrived += 1;
    if (arrived === 2) bothArrived.resolve();
    await bothArrived.promise;
  };
  const mail = await confirmMail(stack, link);
  await expectState(mail, 'sign-in');
  await firstAnswer.promise;
  arrived = 0;
  await mail.locator('#sign-in').click();
  mailTabLeft.resolve();

  await Promise.all([expectState(mail, 'signed-in'), expectState(waiting, 'signed-in')]);
  assert(arrived === 2, 'The two tabs did not return together.');
  await Promise.all([mail.reload(), waiting.reload()]);
  await Promise.all([expectState(mail, 'signed-in'), expectState(waiting, 'signed-in')]);
}

/** Keycloak answers the first tab late, and then with the state of the sign-in in the mail tab. */
async function firstTabNoticesLate(stack) {
  const { waiting, link } = await register(stack);
  const mailTabSignedIn = Promise.withResolvers();
  await waiting.route('**/login-actions/restart*', async (route) => {
    await mailTabSignedIn.promise;
    await route.continue();
  });
  const mail = await confirmMail(stack, link);
  await expectState(mail, 'sign-in');
  await mail.locator('#sign-in').click();
  await expectState(mail, 'signed-in');
  mailTabSignedIn.resolve();
  await expectState(waiting, 'signed-in');
  assert(stack.exchanges === 1, 'The first tab used the code of another sign-in.');
}

/** Signs a new account in and leaves only the app, so Keycloak still knows the person. */
async function leaveTheAppOnly(stack) {
  const { waiting: page, link: firstLink } = await register(stack);
  const firstMail = await confirmMail(stack, firstLink);
  await expectState(firstMail, 'sign-in');
  await firstMail.close();
  await expectState(page, 'signed-in');
  const { subject } = stack.session;
  await page.locator('#leave').click();
  await expectState(page, 'signed-out');
  return { page, subject };
}

async function signsOutAndRegisters(stack, page, subject) {
  assert(stack.session === undefined, 'The old account was signed in again.');
  await page.locator('#switch').click();
  await page.locator('#kc-logout').click();
  const { link } = await fillRegistration(page);
  const mail = await confirmMail(stack, link);
  await expectState(mail, 'sign-in');
  await expectState(page, 'signed-in');
  assert(stack.session.subject !== subject, 'No new account was created.');
  return mail;
}

async function signedInPersonRegisters(stack) {
  const { page, subject } = await leaveTheAppOnly(stack);
  await page.locator('#register').click();
  await expectState(page, 'refused:already_signed_in');
  await signsOutAndRegisters(stack, page, subject);
}

/** The browser has its earlier sign-in again while the form is open, and the form's own is over. */
async function refusedPersonStartsOver(stack) {
  const { page, subject } = await leaveTheAppOnly(stack);
  const signedIn = (await stack.context.cookies(`${REALM_URL}/`)).filter(({ name }) =>
    name.startsWith('KEYCLOAK_'),
  );
  assert(signedIn.length > 0, 'Keycloak set no cookie for the sign-in.');
  await stack.context.clearCookies({ name: /^KEYCLOAK_/u });
  await page.locator('#register').click();
  await page.locator('#firstName').waitFor();
  await stack.context.clearCookies({ name: 'AUTH_SESSION_ID' });
  await stack.context.clearCookies({ name: 'KC_RESTART' });
  await stack.context.addCookies(signedIn);
  await sendRegistration(page);
  await expectState(page, 'refused:already_signed_in');
  const mail = await signsOutAndRegisters(stack, page, subject);
  await mail.locator('#sign-in').click();
  await expectState(mail, 'signed-in');
  await mail.locator('#sign-out').click();
  await expectState(mail, 'sign-in');
  await mail.locator('#sign-in').click();
  await mail.locator('#password').waitFor();
}

/** The person signed out before the registration, and the tab that waited is gone. */
async function mailTabAfterSignOut(stack) {
  const { waiting: page, link } = await register(stack);
  const mailTab = await confirmMail(stack, link);
  await expectState(mailTab, 'sign-in');
  await mailTab.close();
  await expectState(page, 'signed-in');
  await page.locator('#sign-out').click();
  await expectState(page, 'sign-in');

  await page.locator('#register').click();
  const second = await fillRegistration(page);
  await page.close();
  const mail = await confirmMail(stack, second.link);
  await expectState(mail, 'sign-in');
  await mail.reload();
  await expectState(mail, 'sign-in');
  await mail.locator('#sign-in').click();
  await expectState(mail, 'signed-in');
}

async function foreignLink(stack) {
  const page = await stack.context.newPage();
  const requests = [];
  page.on('request', (request) => requests.push(request.url()));
  await page.goto(`${APP}?code=foreign&state=foreign`);
  await expectState(page, 'sign-in');
  await page.reload();
  await expectState(page, 'sign-in');
  assert(
    requests.every((url) => url.startsWith(APP)) && stack.exchanges === 0,
    `A foreign link started something: ${requests.join(' ')}`,
  );
}

const SCENARIOS = {
  'the mail link opens a new tab': mailInNewTab,
  'both tabs return at the same moment': bothAtOnce,
  'the first tab notices the confirmation late': firstTabNoticesLate,
  'a signed-in person creates another account': signedInPersonRegisters,
  'a refused person signs out and creates another account': refusedPersonStartsOver,
  'the mail tab signs in after an earlier sign-out': mailTabAfterSignOut,
  'a foreign link': foreignLink,
};

await createRealm();
const browser = await chromium.launch({ args: ['--disable-dev-shm-usage', '--disable-gpu'] });
let failures = 0;
try {
  for (const [name, scenario] of Object.entries(SCENARIOS)) {
    const stack = await openBrowser(browser);
    try {
      await scenario(stack);
      process.stdout.write(`PASS ${name}\n`);
    } catch (cause) {
      failures += 1;
      process.stdout.write(`FAIL ${name}: ${cause.stack}\n`);
      process.stdout.write(`  ${stack.visits.join('\n  ')}\n`);
      for (const page of stack.context.pages()) process.stdout.write(`  ${await shownBy(page)}\n`);
    } finally {
      await closeBrowser(stack);
    }
  }
} finally {
  await browser.close();
}
process.exitCode = failures === 0 ? 0 : 1;
