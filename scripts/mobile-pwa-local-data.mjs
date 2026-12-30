#!/usr/bin/env node
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { parseArgs } from 'node:util';

import { addressWithCode } from './mobile-pwa/address-with-code.mjs';
import { axeScan } from './mobile-pwa/axe-scan.mjs';
import { heldPage } from './mobile-pwa/held-page.mjs';
import { localData } from './mobile-pwa/local-data.mjs';
import { STEP_TIMEOUT_MS } from './mobile-pwa/pages.mjs';
import { AppServer } from './mobile-pwa/server.mjs';
import { slowFirstVisit } from './mobile-pwa/slow-first-visit.mjs';
import { tapAreas } from './mobile-pwa/tap-areas.mjs';
import {
  erasureBehindAnotherEnd,
  erasureOfUnselectedProfile,
  switchDuringOutage,
} from './mobile-pwa/two-tabs.mjs';

/**
 * Opens the web export of a generated mobile app in Chromium and WebKit, with several tabs of one
 * browser. It signs in, switches and deletes accounts, and reads what the browser still stores. It
 * also measures the size and the place of every control on a small phone with large text, and scans
 * every page with axe in the dark and the light scheme.
 *
 * Usage: mobile-pwa-local-data.mjs [--case NAME ...] DIST_DIR ISSUER [BROWSER ...]
 *
 * ISSUER is the sign-in provider the export was built with. The app and the provider share its
 * port, so run it in a network of its own, for example through scripts/with-loopback-network.sh.
 * The export needs the pages of add-invite-page.mjs and add-switch-page.mjs in scripts/mobile-pwa.
 */
const CASES = {
  'local-data': localData,
  'switch-during-outage': switchDuringOutage,
  'erasure-behind-another-end': erasureBehindAnotherEnd,
  'erasure-of-unselected-profile': erasureOfUnselectedProfile,
  'address-with-code': addressWithCode,
  'held-page': heldPage,
  'slow-first-visit': slowFirstVisit,
  'tap-areas': tapAreas,
  'axe-scan': axeScan,
};

const { values, positionals } = parseArgs({
  options: { case: { type: 'string', multiple: true, default: Object.keys(CASES) } },
  allowPositionals: true,
});
const [directory, issuer, ...names] = positionals;
if (issuer === undefined || values.case.some((name) => !Object.hasOwn(CASES, name))) {
  console.error(
    'usage: mobile-pwa-local-data.mjs [--case NAME ...] DIST_DIR ISSUER [BROWSER ...]\n' +
      `cases: ${Object.keys(CASES).join(', ')}`,
  );
  process.exit(64);
}

async function runCase(browser, name) {
  const label = `${browser.browserType().name()}: ${name}`;
  const started = Date.now();
  const seconds = () => ((Date.now() - started) / 1000).toFixed(1);
  const server = new AppServer(directory, issuer);
  await server.start();
  const context = await browser.newContext({ locale: 'en-US' });
  context.setDefaultTimeout(STEP_TIMEOUT_MS);
  let current = 'start';
  const step = (description) => {
    current = description;
  };
  try {
    await CASES[name]({ context, server, origin: new URL(issuer).origin, step });
    console.log(`${label} passed in ${seconds()} s`);
    return true;
  } catch (error) {
    console.error(`${label} failed at "${current}" after ${seconds()} s`);
    console.error(error);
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
    join(import.meta.dirname, '../typescript/packages/data-contracts-dexie/package.json'),
)('playwright');
let passed = true;
for (const browserName of names.length === 0 ? ['chromium', 'webkit'] : names) {
  const browser = await playwright[browserName].launch();
  for (const name of values.case) passed = (await runCase(browser, name)) && passed;
  await browser.close();
}
process.exitCode = passed ? 0 : 1;
