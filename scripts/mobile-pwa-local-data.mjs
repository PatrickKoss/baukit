#!/usr/bin/env node
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { extname, join, resolve, sep } from 'node:path';

/**
 * Opens the web export of a generated mobile app in Chromium and WebKit. It signs in, reloads,
 * opens a second tab, deletes the profile and reads what the browser still stores.
 *
 * Usage: mobile-pwa-local-data.mjs DIST_DIR ISSUER [BROWSER ...]
 *
 * ISSUER is the sign-in provider the export was built with. The app and the provider share its
 * port, so run it in a network of its own, for example through scripts/with-loopback-network.sh.
 */
const [directory, issuerUrl, ...names] = process.argv.slice(2);
if (issuerUrl === undefined) {
  console.error('usage: mobile-pwa-local-data.mjs DIST_DIR ISSUER [BROWSER ...]');
  process.exit(64);
}
const { origin: ORIGIN, hostname: HOSTNAME, port: PORT } = new URL(issuerUrl);
const PROFILE_ID = 'profile-of-the-browser-test';
const SUBJECT = 'subject-of-the-browser-test';
const OPERATION_ID = '4f0c7d5e-3f58-4a51-9d1b-6a4d2f7c8e90';
const TOKEN_LIFETIME_SECONDS = 600;
const STEP_TIMEOUT_MS = 20_000;
const CONTENT_TYPES = {
  '.css': 'text/css',
  '.html': 'text/html',
  '.ico': 'image/x-icon',
  '.js': 'text/javascript',
  '.json': 'application/json',
  '.png': 'image/png',
  '.ttf': 'font/ttf',
};

function issuedSession() {
  const now = Math.floor(Date.now() / 1000);
  const part = (value) => Buffer.from(JSON.stringify(value)).toString('base64url');
  const claims = {
    iss: ORIGIN,
    sub: SUBJECT,
    sid: 'session',
    iat: now,
    exp: now + TOKEN_LIFETIME_SECONDS,
  };
  return {
    accessToken: `${part({ alg: 'none' })}.${part(claims)}.signature`,
    expiresAt: (now + TOKEN_LIFETIME_SECONDS) * 1000,
    expiresIn: TOKEN_LIFETIME_SECONDS,
    subject: SUBJECT,
  };
}

/** Answers the paths of the sign-in provider and of the API. `undefined` leaves a path to the files. */
function answer(method, url, state) {
  const { pathname, searchParams } = url;
  if (pathname.endsWith('/.well-known/openid-configuration')) {
    const issuer = `${ORIGIN}${pathname.replace('/.well-known/openid-configuration', '')}`;
    return {
      body: {
        issuer,
        authorization_endpoint: `${issuer}/authorize`,
        token_endpoint: `${issuer}/token`,
        end_session_endpoint: `${issuer}/logout`,
      },
    };
  }
  if (pathname.endsWith('/authorize')) {
    const location = new URL(searchParams.get('redirect_uri'));
    location.searchParams.set('code', 'code');
    location.searchParams.set('state', searchParams.get('state'));
    return { status: 302, headers: { location: location.href } };
  }
  if (pathname === '/auth/session/exchange') {
    state.signedIn = true;
    return { body: issuedSession() };
  }
  if (pathname === '/auth/session/refresh') {
    return state.signedIn
      ? { body: issuedSession() }
      : { status: 401, body: { status: 401, code: 'session_invalid' } };
  }
  if (pathname === '/auth/session/logout') {
    state.signedIn = false;
    return { status: 204 };
  }
  if (pathname === '/me' && method === 'DELETE') {
    state.signedIn = false;
    return {
      body: {
        status: 'completed',
        operationId: OPERATION_ID,
        completedAt: new Date().toISOString(),
      },
    };
  }
  if (pathname === '/me') return { body: { id: PROFILE_ID, subject: SUBJECT } };
  if (pathname === '/items') return { body: [] };
  return undefined;
}

async function readExport(directory, pathname) {
  const path = resolve(join(directory, decodeURIComponent(pathname)));
  const isFile = path.startsWith(directory + sep) && extname(path) !== '';
  const file = isFile ? path : join(directory, 'index.html');
  return {
    type: CONTENT_TYPES[extname(file)] ?? 'application/octet-stream',
    data: await readFile(file),
  };
}

function startServer(directory) {
  const state = { signedIn: false };
  const server = createServer((request, response) => {
    const url = new URL(request.url, ORIGIN);
    request.resume();
    const reply = answer(request.method, url, state);
    if (reply !== undefined) {
      response.writeHead(reply.status ?? 200, {
        'content-type': 'application/json',
        ...reply.headers,
      });
      response.end(reply.body === undefined ? undefined : JSON.stringify(reply.body));
      return;
    }
    readExport(directory, url.pathname).then(
      ({ type, data }) => response.writeHead(200, { 'content-type': type }).end(data),
      () => response.writeHead(404).end(),
    );
  });
  return new Promise((done, fail) => {
    server.once('error', fail);
    server.listen(Number(PORT), HOSTNAME, () => done(server));
  });
}

/** Every entry of localStorage, sessionStorage and IndexedDB, with the name of its place. */
function storedInBrowser(page) {
  return page.evaluate(async () => {
    const settled = (request) =>
      new Promise((done, fail) => {
        request.onsuccess = () => done(request.result);
        request.onerror = () => fail(request.error);
      });
    const entries = [
      ...Object.entries(localStorage).map((entry) => `localStorage ${entry.join(' = ')}`),
      ...Object.entries(sessionStorage).map((entry) => `sessionStorage ${entry.join(' = ')}`),
    ];
    for (const { name } of await indexedDB.databases()) {
      entries.push(`IndexedDB ${name}`);
      const database = await settled(indexedDB.open(name));
      for (const store of database.objectStoreNames) {
        const objects = database.transaction(store).objectStore(store);
        const [keys, values] = await Promise.all([
          settled(objects.getAllKeys()),
          settled(objects.getAll()),
        ]);
        entries.push(
          ...keys.map(
            (key, index) => `IndexedDB ${name}/${store} ${JSON.stringify([key, values[index]])}`,
          ),
        );
      }
      database.close();
    }
    return entries;
  });
}

const PARTITION = 'IndexedDB baukit-scoped-';

function ofTheProfile(entries) {
  return entries.filter(
    (entry) => entry.includes(PROFILE_ID) || entry.includes(SUBJECT) || entry.startsWith(PARTITION),
  );
}

async function untilStored(page, description, accepts) {
  const deadline = Date.now() + STEP_TIMEOUT_MS;
  for (;;) {
    const found = ofTheProfile(await storedInBrowser(page));
    if (accepts(found)) return;
    if (Date.now() > deadline) throw new Error(`${description}. Found: ${JSON.stringify(found)}`);
    await page.waitForTimeout(100);
  }
}

async function expectReadyLocalData(page) {
  const status = page.getByText(/^Local data: (ready|blocked)\.$/);
  await status.waitFor();
  const text = await status.textContent();
  if (text !== 'Local data: ready.') throw new Error(`The app shows "${text}"`);
}

function darkMode(page) {
  return page.getByTestId('settings-appearance').getByRole('radio', { name: 'Dark', exact: true });
}

function textColor(page) {
  return page
    .getByText('App settings', { exact: true })
    .first()
    .evaluate((element) => getComputedStyle(element).color);
}

async function untilTextColor(page, description, accepts) {
  const deadline = Date.now() + STEP_TIMEOUT_MS;
  for (;;) {
    const color = await textColor(page);
    if (accepts(color)) return color;
    if (Date.now() > deadline) throw new Error(`${description}. The text is ${color}`);
    await page.waitForTimeout(100);
  }
}

async function checkLocalData(context, step) {
  const page = await context.newPage();
  step('sign in');
  await page.goto(ORIGIN);
  await page.getByTestId('sign-in-screen').waitFor();
  await page
    .getByRole('button', { name: /^(sign in|continue)/i })
    .first()
    .click();
  await expectReadyLocalData(page);

  step('save a preference');
  await page.goto(`${ORIGIN}/settings`);
  const light = await textColor(page);
  await darkMode(page).click();
  const dark = await untilTextColor(page, 'The app did not turn dark', (color) => color !== light);
  await untilStored(
    page,
    'The partition or the preference was not saved',
    (found) =>
      found.some((entry) => entry.startsWith(PARTITION)) &&
      found.some((entry) => entry.includes('-preferences/') && entry.includes(PROFILE_ID)),
  );

  step('reload');
  await page.reload();
  await untilTextColor(page, 'The app forgot the dark mode', (color) => color === dark);
  await page.goto(ORIGIN);
  await expectReadyLocalData(page);

  step('second tab');
  const secondTab = await context.newPage();
  await secondTab.goto(ORIGIN);
  await expectReadyLocalData(secondTab);

  step('delete the profile');
  await page.goto(`${ORIGIN}/delete-profile`);
  await page.getByRole('button', { name: 'Continue to confirmation' }).click();
  await page.getByRole('button', { name: 'Delete profile and sign-in account' }).click();
  await page.getByText('Your profile data and sign-in account have been deleted.').waitFor();
  await secondTab.getByTestId('sign-in-screen').waitFor();
  await untilStored(page, 'The deleted profile left data', (found) => found.length === 0);
}

async function run(playwright, browserName) {
  const started = Date.now();
  const browser = await playwright[browserName].launch();
  let current = 'start';
  const context = await browser.newContext({ locale: 'en-US' });
  context.setDefaultTimeout(STEP_TIMEOUT_MS);
  const seconds = () => ((Date.now() - started) / 1000).toFixed(1);
  try {
    await checkLocalData(context, (name) => {
      current = name;
    });
    console.log(`${browserName}: local data passed in ${seconds()} s`);
    return true;
  } catch (error) {
    console.error(`${browserName}: local data failed at "${current}" after ${seconds()} s`);
    console.error(error);
    for (const page of context.pages()) {
      console.error(`${page.url()}: ${await page.locator('body').innerText()}`);
    }
    return false;
  } finally {
    await browser.close();
  }
}

const playwright = createRequire(
  process.env.PLAYWRIGHT_PACKAGE ??
    join(import.meta.dirname, '../typescript/packages/data-contracts-dexie/package.json'),
)('playwright');
let passed = true;
for (const name of names.length === 0 ? ['chromium', 'webkit'] : names) {
  const server = await startServer(resolve(directory));
  passed = (await run(playwright, name)) && passed;
  server.closeAllConnections();
  await new Promise((done) => server.close(done));
}
process.exitCode = passed ? 0 : 1;
