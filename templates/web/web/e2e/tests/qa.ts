import { expect, type Locator, type Page, type TestInfo } from '@playwright/test';
import AxeBuilder from '@axe-core/playwright';
import { isRecord } from '@baukit/type-guards';

import { ACCENT_SURFACES, type Scheme } from '../../src/settings/accent-presets';
import { stubMatchesMethod } from '../explore/stubs';
import { qaConfig, type QaApiStub, type QaConfig } from '../qa.config';
import { measureSvgText, type SvgTextFailure } from './svg-text-contrast';

export const DEFAULT_LOADING_TEXT = 'Loading';

/** Text the browser checks look for while a route loads. */
export function loadingText(config: Pick<QaConfig, 'loadingText'> = qaConfig): string | RegExp {
  return config.loadingText ?? DEFAULT_LOADING_TEXT;
}

/** Serves every configured API path from a fixture, so no backend is required. */
export async function stubApi(page: Page, stubs: readonly QaApiStub[]): Promise<void> {
  for (const stub of stubs) {
    await page.route(stub.url, async (route) => {
      if (!stubMatchesMethod(stub, route.request().method())) {
        await route.fallback();
        return;
      }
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

interface AxeScan {
  readonly incomplete: AxeFindings;
  readonly violations: AxeFindings;
  readonly unmeasured: AxeFindings;
  readonly svgText: readonly SvgTextFailure[];
}

const CONTRAST_RULE = 'color-contrast';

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
  await expect(root).toHaveCSS('color-scheme', look);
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
 * Runs `action` while every scrolled box of an open dialog is back at its start. axe does not find
 * the background of text that is scrolled out above its box, so it could not measure the contrast.
 */
async function withDialogsAtStart<T>(page: Page, action: () => Promise<T>): Promise<T> {
  const scrolled = await page.evaluateHandle(() =>
    [...document.querySelectorAll('[role="dialog"], [role="alertdialog"], dialog[open]')]
      .flatMap((dialog) => [dialog, ...dialog.querySelectorAll('*')])
      .filter(({ scrollLeft, scrollTop }) => scrollLeft !== 0 || scrollTop !== 0)
      .map((box) => {
        const { scrollLeft: left, scrollTop: top } = box;
        box.scrollTo({ left: 0, top: 0, behavior: 'instant' });
        return { box, left, top };
      }),
  );
  try {
    return await action();
  } finally {
    await scrolled.evaluate((boxes) => {
      for (const { box, left, top } of boxes) box.scrollTo({ left, top, behavior: 'instant' });
    });
  }
}

const POPUPS = [
  '[role="menu"]',
  '[role="listbox"]',
  '[role="dialog"]',
  '[role="alertdialog"]',
  '[role="tooltip"]',
  'dialog[open]',
  '[popover]:popover-open',
].join(', ');

/**
 * Runs `action` while axe ignores the open popups with a plain background, so it can measure the
 * page text below them. They only turn transparent, because hiding them would move the focus and
 * could close them.
 */
async function withoutOpaquePopups<T>(page: Page, action: () => Promise<T>): Promise<T> {
  const animations = await page.evaluateHandle((popups) => {
    const isOpaque = (element: Element): boolean =>
      !/^rgba|\//u.test(getComputedStyle(element).backgroundColor);
    const isFaded = (element: Element | null): boolean =>
      element !== null &&
      (getComputedStyle(element).opacity !== '1' || isFaded(element.parentElement));
    const floatingBox = (element: Element | null): Element | null =>
      element === null || ['absolute', 'fixed'].includes(getComputedStyle(element).position)
        ? element
        : floatingBox(element.parentElement);
    const outermostOpaque = (popup: Element, box: Element): Element | undefined => {
      const path: Element[] = [];
      for (let each: Element | null = popup; each !== null; each = each.parentElement) {
        path.unshift(each);
        if (each === box) break;
      }
      return path.find(isOpaque);
    };
    const covers = [...document.querySelectorAll(popups)].flatMap((popup) => {
      const box = floatingBox(popup);
      const cover = box === null ? undefined : outermostOpaque(popup, box);
      return cover === undefined || isFaded(cover) ? [] : [cover];
    });
    return [...new Set(covers)].map((cover) =>
      cover.animate({ opacity: [0, 0] }, { duration: 1, fill: 'both' }),
    );
  }, POPUPS);
  try {
    return await action();
  } finally {
    await animations.evaluate((running) => {
      for (const animation of running) animation.cancel();
    });
  }
}

/**
 * Scans the page in dark and in light. Any WCAG A or AA violation fails, whatever
 * impact axe assigns it, and so does text whose contrast axe cannot measure. Text in an SVG is
 * measured by `measureSvgText`. The full report, including incomplete checks, is attached so a
 * failure names the offending nodes instead of a bare count.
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

/** Leaves out the content of a transparent popup, which axe passes as hidden without a ratio. */
function measuredTargets(passes: AxeFindings): Set<string> {
  return new Set(
    passes
      .flatMap(({ nodes }) => nodes)
      .filter(({ any }) => any.some(({ data }) => isRecord(data) && 'contrastRatio' in data))
      .map(({ target }) => JSON.stringify(target)),
  );
}

function withoutContrastOf(targets: ReadonlySet<string>, findings: AxeFindings): AxeFindings {
  return findings
    .map((finding) => ({
      ...finding,
      nodes: finding.nodes.filter(
        ({ target }) => finding.id !== CONTRAST_RULE || !targets.has(JSON.stringify(target)),
      ),
    }))
    .filter(({ nodes }) => nodes.length > 0);
}

/**
 * Finds the text whose contrast axe cannot measure. Text that an open popup covers, fully or in
 * part, counts as measured only when it passes with the popup out of the way.
 */
async function unmeasuredText(page: Page, incomplete: AxeFindings): Promise<AxeFindings> {
  const unmeasured = incomplete.filter(({ id }) => id === CONTRAST_RULE);
  if (unmeasured.length === 0) return [];
  const { passes } = await withoutOpaquePopups(page, () =>
    new AxeBuilder({ page }).withRules([CONTRAST_RULE]).analyze(),
  );
  return withoutContrastOf(measuredTargets(passes), unmeasured);
}

/** Leaves out text in an iframe or a shadow root, whose target has more than one selector. */
function contrastTargets(findings: AxeFindings): string[] {
  return findings
    .filter(({ id }) => id === CONTRAST_RULE)
    .flatMap(({ nodes }) => nodes.map(({ target }) => target))
    .flatMap(([selector, ...inner]) =>
      typeof selector === 'string' && inner.length === 0 ? [selector] : [],
    );
}

async function scanOpenPage(page: Page): Promise<AxeScan> {
  const { incomplete, passes, violations } = await new AxeBuilder({ page })
    .withTags([...WCAG_AA_TAGS])
    .analyze();
  const svgText = await measureSvgText(
    page,
    contrastTargets([...violations, ...incomplete, ...passes]),
    (action) => withoutOpaquePopups(page, action),
  );
  const inSvg = new Set([...svgText.targets].map((target) => JSON.stringify([target])));
  return {
    incomplete,
    violations: withoutContrastOf(inSvg, violations),
    unmeasured: await unmeasuredText(page, withoutContrastOf(inSvg, incomplete)),
    svgText: svgText.failures,
  };
}

/** Scans the page as it is now, without a change of look. */
export async function scanWithAxe(page: Page): Promise<AxeScan> {
  return withoutInertContent(page, () => withDialogsAtStart(page, () => scanOpenPage(page)));
}

async function scan(page: Page, testInfo: TestInfo, screen: string): Promise<void> {
  const { incomplete, svgText, unmeasured, violations } = await scanWithAxe(page);
  await testInfo.attach(`axe-${screen}`, {
    body: Buffer.from(JSON.stringify({ incomplete, svgText, violations }, null, 2)),
    contentType: 'application/json',
  });
  expect
    .soft(describeFindings(violations), `${screen} has WCAG A or AA axe violations`)
    .toEqual([]);
  expect
    .soft(describeFindings(unmeasured), `${screen} has text whose contrast axe cannot measure`)
    .toEqual([]);
  expect
    .soft(svgText, `${screen} has SVG text with low contrast or none that can be measured`)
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
