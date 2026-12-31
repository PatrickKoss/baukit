import { expect, test, type Locator, type Page, type Request } from '@playwright/test';

import table from '../navigation-back.json' with { type: 'json' };
import { qaConfig } from '../qa.config';
import { loadingText, openRoute, stubApi } from './qa';

interface BackStep {
  /** Accessible name of the control to press, or each one in order when the first opens a menu. */
  readonly press?: string | readonly string[];
  /** Address to load instead, as a link from another app does. */
  readonly open?: string;
  readonly screen: string;
}

interface BackRow {
  readonly name: string;
  readonly start: string;
  readonly steps: readonly BackStep[];
  /** The screens that Back shows, up to the first one of the visit. */
  readonly back: readonly string[];
  /** The Back button of the app on the last screen, and the screen it opens. */
  readonly button?: { readonly press: string; readonly screen: string };
  /** Reloads the last screen before going back. */
  readonly reload?: boolean;
  /** Accessible name of a field on the first screen that keeps its text until Back returns. */
  readonly field?: string;
  /** Every screen of the visit is taller than the window, so leaving it must scroll the window. */
  readonly scroll?: boolean;
}

interface Visit {
  readonly screen: string;
  readonly headings: readonly string[];
  readonly scrollY: number;
}

const SCROLL_BY = 150;
const SETTLED_MS = 500;
const LOAD_TIMEOUT_MS = 20_000;
/** A page may show more once one of these is answered. Event sources stay open and don't count. */
const DATA_REQUESTS: readonly string[] = ['fetch', 'xhr', 'script'];
const TYPED = 'Typed before leaving';
const rows: readonly BackRow[] = table;

const scrollY = (page: Page) => page.evaluate(() => Math.round(window.scrollY));

/** Navigators that keep earlier screens mounted mark them inert and aria-hidden. */
const OUTSIDE_HIDDEN_SCREENS = ':not([inert] *, [aria-hidden="true"] *)';

const headingsOn = (page: Page) =>
  page.locator(`:is(h1, h2)${OUTSIDE_HIDDEN_SCREENS}`).filter({ visible: true });

const headingsOf = (page: Page) => headingsOn(page).allInnerTexts();

async function expectScreen(page: Page, screen: string): Promise<void> {
  await expect(page).toHaveURL(screen);
  await expect(headingsOn(page).first()).toBeVisible();
  const loading = page
    .getByText(loadingText(), { exact: false })
    .and(page.locator(OUTSIDE_HIDDEN_SCREENS))
    .filter({ visible: true });
  await expect(loading).toHaveCount(0);
}

interface DataRequests {
  readonly started: readonly string[];
  readonly running: ReadonlySet<Request>;
}

/** Follows the requests for data from now on. A navigation ends those of the document it leaves. */
function watchDataRequests(page: Page): DataRequests {
  const started: string[] = [];
  const running = new Set<Request>();
  page.on('request', (request) => {
    if (!DATA_REQUESTS.includes(request.resourceType())) return;
    started.push(request.url());
    running.add(request);
  });
  page.on('requestfinished', (request) => running.delete(request));
  page.on('requestfailed', (request) => running.delete(request));
  return { started, running };
}

/**
 * The headings once they stayed the same for `SETTLED_MS` in which no request for data ran, because
 * a screen may add headings after its data without any sign that it waits. A timeout names the
 * requests that still run or that started since the last look.
 */
async function settledHeadings(page: Page, requests: DataRequests): Promise<readonly string[]> {
  let seen: { headings: readonly string[]; requests: readonly string[] } | undefined;
  await expect(async () => {
    const before = seen;
    seen = undefined;
    const headings = await headingsOf(page);
    const running = [...requests.running].map((request) => request.url());
    expect(running, 'the page waits for no request').toEqual([]);
    expect(headings).not.toEqual([]);
    seen = { headings, requests: [...requests.started] };
    expect(seen).toEqual(before);
  }).toPass({ intervals: [SETTLED_MS], timeout: LOAD_TIMEOUT_MS });
  return seen?.headings ?? [];
}

/** The scroll position once it stopped changing, because `scroll-behavior: smooth` animates it. */
async function settledScrollY(page: Page): Promise<number> {
  let top = Number.NaN;
  await expect(async () => {
    const before = top;
    top = await scrollY(page);
    expect(top).toBe(before);
  }).toPass({ intervals: [SETTLED_MS], timeout: LOAD_TIMEOUT_MS });
  return top;
}

function controlNamed(page: Page, name: string): Locator {
  const named = { name, exact: true } as const;
  return page
    .getByRole('link', named)
    .or(page.getByRole('button', named))
    .or(page.getByRole('menuitem', named))
    .first();
}

/** Scrolls a little, or down to the control to press, and remembers the screen as the user leaves it. */
async function leave(
  page: Page,
  screen: string,
  { scrolls, requests }: { readonly scrolls: boolean; readonly requests: DataRequests },
  presses?: string | readonly string[],
): Promise<Visit> {
  await expectScreen(page, screen);
  const headings = await settledHeadings(page, requests);
  const before = await scrollY(page);
  await page.evaluate((top) => {
    window.scrollBy(0, top);
  }, SCROLL_BY);
  const [first] = [presses ?? []].flat();
  if (first !== undefined) await controlNamed(page, first).scrollIntoViewIfNeeded();
  const after = await settledScrollY(page);
  if (scrolls) expect(after, `${screen} scrolls the window`).toBeGreaterThan(before);
  return { screen, headings, scrollY: after };
}

async function expectVisit(page: Page, visit: Visit): Promise<void> {
  await expectScreen(page, visit.screen);
  await expect
    .poll(() => headingsOf(page), { message: `${visit.screen} shows` })
    .toEqual(visit.headings);
  await expect
    .poll(() => scrollY(page), { message: `${visit.screen} scrolls` })
    .toBe(visit.scrollY);
}

async function press(page: Page, names: string | readonly string[]): Promise<void> {
  for (const name of [names].flat()) {
    await controlNamed(page, name).click();
  }
}

async function walk(page: Page, row: BackRow): Promise<readonly Visit[]> {
  const requests = watchDataRequests(page);
  await openRoute(page, row.start, qaConfig.authentication !== undefined);
  await expectScreen(page, row.start);
  if (row.field !== undefined) await page.getByLabel(row.field).fill(TYPED);
  const leaving = { scrolls: row.scroll === true, requests };
  const visits = [];
  let screen = row.start;
  for (const step of row.steps) {
    visits.push(await leave(page, screen, leaving, step.press));
    if (step.press !== undefined) await press(page, step.press);
    else await page.goto(step.open ?? step.screen);
    screen = step.screen;
  }
  visits.push(await leave(page, screen, leaving));
  return visits;
}

test.describe('back', () => {
  test.beforeEach(async ({ page }) => {
    await stubApi(page, qaConfig.apiStubs);
  });

  for (const row of rows) {
    test(`the browser goes back ${row.name}`, async ({ page }) => {
      const visits = await walk(page, row);
      expect(row.back, 'the row names every screen of the visit').toEqual(
        visits
          .slice(0, -1)
          .map(({ screen }) => screen)
          .reverse(),
      );
      if (row.reload === true) await page.reload();
      for (const visit of visits.slice(0, -1).reverse()) {
        await page.goBack();
        await expectVisit(page, visit);
      }
      if (row.field !== undefined) await expect(page.getByLabel(row.field)).toHaveValue(TYPED);
      for (const visit of visits.slice(1)) {
        await page.goForward();
        await expectVisit(page, visit);
      }
    });

    const { button } = row;
    if (button === undefined) continue;
    test(`the app goes back ${row.name}`, async ({ page }) => {
      await walk(page, row);
      await press(page, button.press);
      await expectScreen(page, button.screen);
    });
  }
});
