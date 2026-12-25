import { randomBytes } from 'node:crypto';

import { chromium, webkit } from '@playwright/test';

import {
  APP,
  assert,
  CLIENT_ID,
  closeBrowser,
  form,
  json,
  KEYCLOAK,
  MAILBOX,
  openBrowser,
  REALM,
  REALM_URL,
  STEP_TIMEOUT_MS,
} from './second-tab-app.mjs';

const PASSWORD = 'second-tab-password';
/** Long enough for the app to leave a page that it was about to leave. */
const QUIET_MS = 2_000;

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

const newAddress = () => `person-${randomBytes(6).toString('hex')}@example.test`;

/** Fills and sends the registration form that `page` shows, and returns the e-mail address. */
async function sendRegistration(page, address = newAddress()) {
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

async function openForm(stack) {
  const page = await openApp(stack);
  await expectState(page, 'sign-in');
  await page.locator('#register').click();
  await page.locator('#firstName').waitFor();
  return page;
}

/** Keycloak ends the sign-in of the browser each time that it shows a registration form. */
async function firstTabSignsInBeside(stack, form, { waiting, link }) {
  await form.locator('#firstName').fill('Typed');
  const mail = await confirmMail(stack, link);
  await expectState(mail, 'sign-in');
  await expectState(waiting, 'signed-in');
  await new Promise((resolve) => setTimeout(resolve, QUIET_MS));
  assert((await form.locator('#firstName').inputValue()) === 'Typed', 'The form lost its text.');
}

async function secondFormIsOpen(stack) {
  const registration = await register(stack);
  await firstTabSignsInBeside(stack, await openForm(stack), registration);
}

async function secondFormHasAnError(stack) {
  const registration = await register(stack);
  const form = await openForm(stack);
  await sendRegistration(form, registration.address);
  await form.locator('#input-error-email').waitFor();
  await firstTabSignsInBeside(stack, form, registration);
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

/** Holds the request that comes before the registration form until `release` is called. */
async function holdForm(stack, page) {
  const { promise, resolve: release } = Promise.withResolvers();
  let isHeld = false;
  await page.route('**/.well-known/openid-configuration', async (route) => {
    if (!isHeld && stack.visits.some((visit) => visit.includes('error=login_required'))) {
      isHeld = true;
      await promise;
    }
    await route.continue().catch((cause) => {
      if (!page.isClosed()) process.stdout.write(`  A held request is over: ${cause.message}\n`);
    });
  });
  return release;
}

const historyOf = (page) => page.evaluate('history.length');

async function backFromTheForm(stack) {
  const page = await openApp(stack);
  await expectState(page, 'sign-in');
  const entries = await historyOf(page);
  const release = await holdForm(stack, page);
  await page.locator('#register').dblclick();
  await expectState(page, 'opening');
  release();
  await page.locator('#firstName').waitFor();
  assert((await historyOf(page)) === entries + 1, 'The question left an entry in the history.');

  await page.goBack();
  await expectState(page, 'sign-in');
  const visits = stack.visits.length;
  await new Promise((resolve) => setTimeout(resolve, QUIET_MS));
  await expectState(page, 'sign-in');
  assert(stack.visits.length === visits, 'The sign-in screen left again on its own.');

  await page.goForward();
  await page.locator('#firstName').waitFor();
  await page.goBack();
  await expectState(page, 'sign-in');
  await page.locator('#register').click();
  await page.locator('#firstName').waitFor();
}

async function reloadBeforeTheForm(stack) {
  const page = await openApp(stack);
  await expectState(page, 'sign-in');
  const release = await holdForm(stack, page);
  await page.locator('#register').click();
  await expectState(page, 'opening');
  await page.reload();
  await expectState(page, 'sign-in');
  release();
  await new Promise((resolve) => setTimeout(resolve, QUIET_MS));
  await expectState(page, 'sign-in');
  await page.locator('#register').click();
  await page.locator('#firstName').waitFor();
}

/** An error page comes in place of the answer, and then the provider answers that it is busy. */
async function questionFails(stack) {
  const page = await openApp(stack);
  await expectState(page, 'sign-in');
  const isQuestion = ({ searchParams }) => searchParams.get('prompt') === 'none';
  await page.route(isQuestion, (route) => route.fulfill({ status: 503, body: 'Down' }), {
    times: 1,
  });
  await page.locator('#register').click();
  await page.getByText('Down').waitFor();
  await page.goBack();
  await expectState(page, 'sign-in');

  await page.route(
    isQuestion,
    (route) => {
      const state = new URL(route.request().url()).searchParams.get('state');
      const busy = `${APP}?${new URLSearchParams({ error: 'temporarily_unavailable', state })}`;
      return route.fulfill({
        contentType: 'text/html',
        body: `<script>location.replace(${JSON.stringify(busy)})</script>`,
      });
    },
    { times: 1 },
  );
  await page.locator('#register').click();
  await expectState(page, 'refused:other');
  await page.locator('#register').click();
  await page.locator('#firstName').waitFor();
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
  'a second tab shows the registration form': secondFormIsOpen,
  'a second tab shows an error in the registration form': secondFormHasAnError,
  'a signed-in person creates another account': signedInPersonRegisters,
  'a refused person signs out and creates another account': refusedPersonStartsOver,
  'the mail tab signs in after an earlier sign-out': mailTabAfterSignOut,
  'Back from the registration form': backFromTheForm,
  'a reload before the registration form is there': reloadBeforeTheForm,
  'the question before a registration fails': questionFails,
  'a foreign link': foreignLink,
};

await createRealm();
const browser = await (process.env.SECOND_TAB_BROWSER === 'webkit'
  ? webkit.launch()
  : chromium.launch({ args: ['--disable-dev-shm-usage', '--disable-gpu'] }));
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
