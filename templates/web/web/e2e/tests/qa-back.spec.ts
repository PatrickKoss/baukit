import { expect, test, type Page } from '@playwright/test';

import table from '../navigation-back.json' with { type: 'json' };
import { qaConfig } from '../qa.config';
import { openRoute, stubApi } from './qa';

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
}

interface Visit {
  readonly screen: string;
  readonly headings: readonly string[];
  readonly scrollY: number;
}

const SCROLL_BY = 150;
const TYPED = 'Typed before leaving';
const rows: readonly BackRow[] = table;

const scrollY = (page: Page) => page.evaluate(() => Math.round(window.scrollY));

async function expectScreen(page: Page, screen: string): Promise<readonly string[]> {
  await expect(page).toHaveURL(screen);
  const headings = page.locator('h1, h2').filter({ visible: true });
  await expect(headings.first()).toBeVisible();
  await expect(page.getByText('Loading', { exact: false })).toHaveCount(0);
  return headings.allInnerTexts();
}

/** Scrolls a little and remembers the screen as the user leaves it. */
async function leave(page: Page, screen: string): Promise<Visit> {
  const headings = await expectScreen(page, screen);
  await page.evaluate((top) => {
    window.scrollBy(0, top);
  }, SCROLL_BY);
  return { screen, headings, scrollY: await scrollY(page) };
}

async function expectVisit(page: Page, visit: Visit): Promise<void> {
  expect(await expectScreen(page, visit.screen)).toEqual(visit.headings);
  await expect
    .poll(() => scrollY(page), { message: `${visit.screen} scrolls` })
    .toBe(visit.scrollY);
}

async function press(page: Page, names: string | readonly string[]): Promise<void> {
  for (const name of [names].flat()) {
    const named = { name, exact: true } as const;
    const control = page
      .getByRole('link', named)
      .or(page.getByRole('button', named))
      .or(page.getByRole('menuitem', named));
    await control.first().click();
  }
}

async function walk(page: Page, row: BackRow): Promise<readonly Visit[]> {
  await openRoute(page, row.start, qaConfig.authentication !== undefined);
  await expectScreen(page, row.start);
  if (row.field !== undefined) await page.getByLabel(row.field).fill(TYPED);
  const visits = [];
  let screen = row.start;
  for (const step of row.steps) {
    visits.push(await leave(page, screen));
    if (step.press !== undefined) await press(page, step.press);
    else await page.goto(step.open ?? step.screen);
    screen = step.screen;
  }
  visits.push(await leave(page, screen));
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
