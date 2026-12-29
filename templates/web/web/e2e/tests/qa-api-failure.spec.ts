import { expect, test, type Browser, type Locator, type Page } from '@playwright/test';

import { qaConfig, type QaRoute } from '../qa.config';
import { installSession, loadingText, stubApi } from './qa';

type Fault = 'a 500' | 'a dropped connection';

const FAULTS: readonly Fault[] = ['a 500', 'a dropped connection'];
const TIMEOUT_PER_CALL_MS = 45_000;
const QUIET_MS = 500;

interface ApiCall {
  readonly method: string;
  readonly path: string;
}

const callName = (call: ApiCall): string => `${call.method} ${call.path}`;

async function preparePage(page: Page, route: QaRoute): Promise<void> {
  await stubApi(page, qaConfig.apiStubs);
  await stubApi(page, route.apiStubs ?? []);
  if (route.authenticated === true) await installSession(page);
}

async function withPage<T>(browser: Browser, use: (page: Page) => Promise<T>): Promise<T> {
  const context = await browser.newContext();
  try {
    return await use(await context.newPage());
  } finally {
    await context.close();
  }
}

async function expectSettled(page: Page, route: QaRoute): Promise<void> {
  await expect(page.getByRole('heading', { name: route.heading, level: 1 })).toBeVisible();
  await expect(page.getByText(loadingText(), { exact: false })).toHaveCount(0);
}

/** The calls the page sends while it loads, read from the browser so that no list can go stale. */
async function recordCalls(page: Page, route: QaRoute): Promise<readonly ApiCall[]> {
  const calls = new Map<string, ApiCall>();
  page.on('request', (request) => {
    if (!['fetch', 'xhr'].includes(request.resourceType())) return;
    const call = { method: request.method(), path: new URL(request.url()).pathname };
    calls.set(callName(call), call);
  });
  await preparePage(page, route);
  await page.goto(route.path);
  await expectSettled(page, route);
  let seen = -1;
  await expect
    .poll(
      () => {
        const quiet = calls.size === seen;
        seen = calls.size;
        return quiet;
      },
      { intervals: [QUIET_MS], message: `${route.name} keeps sending new calls` },
    )
    .toBe(true);
  const exceptions = [...(qaConfig.silentCalls ?? []), ...(route.silentCalls ?? [])];
  const silent = new Set(exceptions.map((exception) => exception.path));
  return [...calls.values()].filter((call) => !silent.has(call.path));
}

interface Outage {
  /** Lets the call through again. */
  readonly end: () => void;
  /** How often the call went through since then. */
  readonly recovered: () => number;
}

async function failCall(page: Page, call: ApiCall, fault: Fault): Promise<Outage> {
  let failing = true;
  let recovered = 0;
  await page.route(
    (url) => url.pathname === call.path,
    async (route) => {
      if (route.request().method() !== call.method) return route.fallback();
      if (!failing) {
        recovered += 1;
        return route.fallback();
      }
      if (fault === 'a dropped connection') return route.abort('connectionreset');
      return route.fulfill({
        status: 500,
        contentType: 'application/json',
        body: JSON.stringify({ title: 'Internal Server Error' }),
      });
    },
  );
  return {
    end: () => {
      failing = false;
    },
    recovered: () => recovered,
  };
}

/** An error without a button or a link leaves the user stuck, so it does not count. */
function errorWithWayOut(page: Page): { readonly error: Locator; readonly wayOut: Locator } {
  const action = page.getByRole('button').or(page.getByRole('link'));
  const error = page.getByRole('alert').filter({ has: action });
  return { error, wayOut: error.first().getByRole('button').or(error.first().getByRole('link')) };
}

async function expectRecovery(
  page: Page,
  route: QaRoute,
  call: ApiCall,
  fault: Fault,
): Promise<void> {
  const name = callName(call);
  await preparePage(page, route);
  const outage = await failCall(page, call, fault);
  await page.goto(route.path);

  const { error, wayOut } = errorWithWayOut(page);
  await expect(
    error.first(),
    `${name} fails with ${fault}: the page needs a role="alert" with a button or a link`,
  ).toBeVisible();

  outage.end();
  await wayOut.first().click();
  await expect
    .poll(outage.recovered, { message: `${name}: the way out never sends the call again` })
    .toBeGreaterThan(0);
  await expect(error, `${name}: the error stays after the call went through`).toHaveCount(0);
  await expectSettled(page, route);
}

/**
 * Every API call of a route fails for one load. The page has to say so and offer a way out, and
 * using it has to bring the page back. The app may retry on its own first, so the call keeps
 * failing until the error is on screen.
 */
test.describe('API failure', () => {
  for (const route of qaConfig.routes) {
    for (const fault of FAULTS) {
      test(`${route.name} recovers from ${fault} of each call`, async ({ browser }) => {
        const calls = await withPage(browser, (page) => recordCalls(page, route));
        test.setTimeout(TIMEOUT_PER_CALL_MS * (calls.length + 1));
        for (const call of calls) {
          await test.step(callName(call), () =>
            withPage(browser, (page) => expectRecovery(page, route, call, fault)),
          );
        }
      });
    }
  }
});
