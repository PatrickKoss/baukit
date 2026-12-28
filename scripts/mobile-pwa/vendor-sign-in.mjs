#!/usr/bin/env node
import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { parseArgs } from 'node:util';

import { chooseAccount, expectDataOf, startSignIn, STEP_TIMEOUT_MS } from './pages.mjs';
import { AppServer, FIRST } from './server.mjs';
import { serveVendor, VENDORS } from './vendors.mjs';

/**
 * Opens the web export of a generated mobile app that signs in with Clerk or WorkOS, under the
 * policy in its `csp.txt`. It opens a link signed out, signs in and expects the page of the link.
 * A message of the browser console at level `error` or an uncaught error fails the run.
 *
 * Usage: vendor-sign-in.mjs DIST_DIR clerk|workos VENDOR_HOSTNAME [BROWSER ...]
 *
 * The script answers for the vendor and for the API, so it needs no account and no network.
 */
const ORIGIN = 'http://localhost:4173';
const LINK = '/settings';

const { positionals } = parseArgs({ allowPositionals: true });
const [directory, vendorName, hostname, ...names] = positionals;
if (hostname === undefined || !Object.hasOwn(VENDORS, vendorName)) {
  console.error('usage: vendor-sign-in.mjs DIST_DIR clerk|workos VENDOR_HOSTNAME [BROWSER ...]');
  process.exit(64);
}

function collectErrors(context) {
  const errors = [];
  context.on('console', (message) => {
    if (message.type() === 'error') errors.push(`${message.text()} (${message.location().url})`);
  });
  context.on('weberror', (error) => errors.push(error.error().stack));
  return errors;
}

function expectNoErrors(errors) {
  if (errors.length > 0) throw new Error(`The browser reports errors:\n${errors.join('\n')}`);
}

async function expectAddress(page, address) {
  await page.waitForURL(address, { timeout: STEP_TIMEOUT_MS });
}

async function signInFromLink({ context, errors, step }) {
  step('open the sign-in page');
  const page = await context.newPage();
  await page.goto(`${ORIGIN}${LINK}`);
  const button = page.getByRole('button', { name: /^sign in with/i });
  await button.and(page.locator(':enabled')).waitFor();
  expectNoErrors(errors);

  step('leave for the vendor');
  await startSignIn(page);

  step('return to the page of the link');
  await chooseAccount(page, FIRST);
  await page.getByTestId('settings-appearance').waitFor();
  await expectAddress(page, `${ORIGIN}${LINK}`);

  step('stay signed in after a reload');
  await page.goto(ORIGIN);
  await expectDataOf(page, FIRST);
  await expectAddress(page, `${ORIGIN}/`);
  expectNoErrors(errors);
}

async function run(browser, policy) {
  const label = `${browser.browserType().name()}: sign-in with ${vendorName}`;
  const started = Date.now();
  const seconds = () => ((Date.now() - started) / 1000).toFixed(1);
  const server = new AppServer(directory, ORIGIN, { policy });
  await server.start();
  const context = await browser.newContext({ locale: 'en-US' });
  context.setDefaultTimeout(STEP_TIMEOUT_MS);
  const errors = collectErrors(context);
  let current = 'start';
  const step = (description) => {
    current = description;
  };
  try {
    await serveVendor(context, new VENDORS[vendorName](hostname), ORIGIN);
    await signInFromLink({ context, errors, step });
    console.log(`${label} passed in ${seconds()} s`);
    return true;
  } catch (error) {
    console.error(`${label} failed at "${current}" after ${seconds()} s`);
    console.error(error);
    console.error(`Errors of the browser: ${JSON.stringify(errors)}`);
    for (const page of context.pages()) {
      const text = await page
        .locator('body')
        .innerText({ timeout: 1_000 })
        .catch(() => 'the page does not answer');
      console.error(`${page.url()}: ${text}`);
    }
    return false;
  } finally {
    await context.close();
    await server.stop();
  }
}

const playwright = createRequire(
  process.env.PLAYWRIGHT_PACKAGE ??
    join(import.meta.dirname, '../../typescript/packages/data-contracts-dexie/package.json'),
)('playwright');
const policy = (await readFile(join(directory, 'csp.txt'), 'utf8')).trim();
let passed = true;
for (const browserName of names.length === 0 ? ['chromium'] : names) {
  const browser = await playwright[browserName].launch();
  passed = (await run(browser, policy)) && passed;
  await browser.close();
}
process.exitCode = passed ? 0 : 1;
