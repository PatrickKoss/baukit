import { expect, type Locator, type Page, type TestInfo } from '@playwright/test';
import AxeBuilder from '@axe-core/playwright';

import { ACCENT_SURFACES, type Scheme } from '../../src/settings/accent-presets';
import { qaConfig, type QaApiStub } from '../qa.config';

/** Serves every configured API path from a fixture, so no backend is required. */
export async function stubApi(page: Page, stubs: readonly QaApiStub[]): Promise<void> {
  for (const stub of stubs) {
    await page.route(stub.url, async (route) => {
      await route.fulfill({
        status: stub.status,
        contentType: 'application/json',
        body: JSON.stringify(stub.body),
      });
    });
  }
}

/** Fails every configured API path with 401, standing in for an expired session. */
export async function expireSession(page: Page, url: string): Promise<void> {
  await page.unroute(url);
  await page.route(url, async (route) => {
    await route.fulfill({
      status: 401,
      contentType: 'application/json',
      body: JSON.stringify({ title: 'Unauthorized' }),
    });
  });
}

/** Rejects the API and the session routes, as when the backend session has ended. */
export async function expireAuthenticatedSession(page: Page, apiUrl: string): Promise<void> {
  await expireSession(page, apiUrl);
  for (const stub of qaConfig.authentication?.apiStubs ?? []) {
    await expireSession(page, stub.url);
  }
}

/** Serves the API and the session routes again after an expiry. */
export async function restoreAuthenticatedSession(page: Page, apiUrl: string): Promise<void> {
  const sessionStubs = qaConfig.authentication?.apiStubs ?? [];
  await page.unroute(apiUrl);
  for (const stub of sessionStubs) {
    await page.unroute(stub.url);
  }
  await stubApi(page, qaConfig.apiStubs);
  await stubApi(page, sessionStubs);
}

export async function expectInitialDialogFocus(dialog: Locator, name: string): Promise<void> {
  await expect(dialog.locator(':focus')).toHaveAccessibleName(name);
}

/** Installs the signed-in state. Routes registered after this call win over its stubs. */
export async function installSession(page: Page): Promise<void> {
  const authentication = qaConfig.authentication;
  if (authentication === undefined) {
    throw new Error('This QA case requires authentication, but no authentication state exists.');
  }
  await page.addInitScript((entries) => {
    for (const entry of entries) {
      localStorage.setItem(entry.key, entry.value);
    }
  }, authentication.localStorage);
  await stubApi(page, authentication.apiStubs);
}

export async function openRoute(page: Page, path: string, authenticated = false): Promise<void> {
  if (authenticated) await installSession(page);
  await page.goto(path);
}

/** WCAG 2.2 level A and AA, the success criteria EN 301 549 clause 9 requires. */
export const WCAG_AA_TAGS = ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'] as const;

type AxeFindings = Awaited<ReturnType<AxeBuilder['analyze']>>['violations'];

/** Ends with the look that Playwright gives a new page. */
const LOOKS = ['dark', 'light'] as const satisfies readonly Scheme[];

function rgb(hex: string): string {
  const channels = [1, 3, 5].map((start) => Number.parseInt(hex.slice(start, start + 2), 16));
  return `rgb(${channels.join(', ')})`;
}

/** Switches the device of the open page to `look`, and fails when the page does not follow. */
async function showLook(page: Page, look: Scheme): Promise<void> {
  await page.emulateMedia({ colorScheme: look });
  const root = page.locator('html');
  await expect(root).toHaveAttribute('data-theme', look);
  await expect(root).toHaveCSS('background-color', rgb(ACCENT_SURFACES[look][0]));
}

/**
 * Runs `action` while the inert page behind an open dialog is hidden. For text on several lines,
 * axe compares all elements below each line, also those that an opaque dialog covers, and gives up
 * on the contrast when they differ.
 */
async function withoutInertContent<T>(page: Page, action: () => Promise<T>): Promise<T> {
  const sheet = await page.evaluateHandle(() => {
    const hidden = new CSSStyleSheet();
    hidden.replaceSync('[inert], [inert] * { visibility: hidden !important; }');
    document.adoptedStyleSheets.push(hidden);
    return hidden;
  });
  try {
    return await action();
  } finally {
    await sheet.evaluate((hidden) => {
      document.adoptedStyleSheets = document.adoptedStyleSheets.filter((each) => each !== hidden);
    });
  }
}

/**
 * Scans the page in dark and in light. Any WCAG A or AA violation fails, whatever
 * impact axe assigns it, and so does text whose contrast axe cannot measure. The full
 * report, including incomplete checks, is attached so a failure names the offending
 * nodes instead of a bare count.
 */
export async function expectNoAxeViolations(
  page: Page,
  testInfo: TestInfo,
  screen: string,
): Promise<void> {
  for (const look of LOOKS) {
    await showLook(page, look);
    await scan(page, testInfo, `${screen} in ${look}`);
  }
}

function describeFindings(findings: AxeFindings): unknown[] {
  return findings.map(({ help, id, impact, nodes }) => ({
    help,
    id,
    impact,
    nodes: nodes.map(({ failureSummary, html, target }) => ({ failureSummary, html, target })),
  }));
}

async function scan(page: Page, testInfo: TestInfo, screen: string): Promise<void> {
  const { incomplete, violations } = await withoutInertContent(page, () =>
    new AxeBuilder({ page }).withTags([...WCAG_AA_TAGS]).analyze(),
  );
  await testInfo.attach(`axe-${screen}`, {
    body: Buffer.from(JSON.stringify({ incomplete, violations }, null, 2)),
    contentType: 'application/json',
  });
  expect
    .soft(describeFindings(violations), `${screen} has WCAG A or AA axe violations`)
    .toEqual([]);
  const unmeasured = incomplete.filter(({ id }) => id === 'color-contrast');
  expect
    .soft(describeFindings(unmeasured), `${screen} has text whose contrast axe cannot measure`)
    .toEqual([]);
}

/** Moves focus to the document body without activating anything. */
export async function resetFocusToBody(page: Page): Promise<void> {
  await page.evaluate(() => {
    document.body.setAttribute('tabindex', '-1');
    document.body.focus();
    document.body.removeAttribute('tabindex');
  });
}

/** Tabs `presses` times and fails if focus ever leaves the container subtree. */
export async function expectFocusStaysInside(
  page: Page,
  container: Locator,
  presses: number,
): Promise<void> {
  for (let press = 0; press < presses; press += 1) {
    await page.keyboard.press('Tab');
    await expect
      .poll(() => container.evaluate((element) => element.contains(document.activeElement)), {
        message: `Tab press ${String(press + 1)} escaped the container`,
      })
      .toBe(true);
  }
}

export interface FocusVisual {
  readonly boxShadow: string;
  readonly outlineColor: string;
  readonly outlineOffset: string;
  readonly outlineStyle: string;
  readonly outlineWidth: string;
}

export async function computedFocusVisual(locator: Locator): Promise<FocusVisual> {
  return locator.evaluate((element) => {
    const style = getComputedStyle(element);
    return {
      boxShadow: style.boxShadow,
      outlineColor: style.outlineColor,
      outlineOffset: style.outlineOffset,
      outlineStyle: style.outlineStyle,
      outlineWidth: style.outlineWidth,
    };
  });
}

/**
 * Two synchronous DOM clicks in one task. Deliberately not `dblclick`, so a
 * handler cannot debounce on event timing and still pass.
 */
export async function rapidDoubleClick(locator: Locator): Promise<void> {
  await locator.evaluate((element: HTMLElement) => {
    element.click();
    element.click();
  });
}

export interface Box {
  readonly height: number;
  readonly width: number;
  readonly x: number;
  readonly y: number;
}

/** Measures the screen and its scrolling ancestor in the same layout. */
export async function scrollingLayout(locator: Locator): Promise<{ screen: Box; scroller: Box }> {
  return locator.evaluate((element) => {
    const screenRectangle = element.getBoundingClientRect();
    const screen = {
      height: screenRectangle.height,
      width: screenRectangle.width,
      x: screenRectangle.x,
      y: screenRectangle.y,
    };
    let candidate: HTMLElement | null = element as HTMLElement;
    while (candidate) {
      const { overflowY } = window.getComputedStyle(candidate);
      if (overflowY === 'auto' || overflowY === 'scroll') {
        const { height, width, x, y } = candidate.getBoundingClientRect();
        return { screen, scroller: { height, width, x, y } };
      }
      candidate = candidate.parentElement;
    }
    const { height, width, x, y } = document.documentElement.getBoundingClientRect();
    return { screen, scroller: { height, width, x, y } };
  });
}
