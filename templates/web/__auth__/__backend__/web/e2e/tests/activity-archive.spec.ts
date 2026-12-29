import { expect, test, type Page } from '@playwright/test';

import { ACTIVITY_PAGE } from '../../src/activity/options';
import { qaConfig } from '../qa.config';
import { ACTIVITY_URL, stubEntry } from '../qa-activity';
import { expectNoAxeViolations, openRoute, stubApi } from './qa';
import { everythingStored } from './stored';

const PATH = '/settings/activity';
const REQUESTS_URL = '**/me/activity/archive-requests';
const RESULT_URL = '**/me/activity/archive-requests/*/result*';
const DAY_MS = 86_400_000;
const CREATED = 202;
const NOT_FOUND = 404;

type State = 'expired' | 'queued' | 'ready';

/** Stands in for the server of one account. All pages that it serves see the same requests. */
class ArchiveServer {
  private state: State | undefined;
  private period = { from: '', to: '' };

  become(state: State | undefined): void {
    this.state = state;
  }

  private request() {
    return {
      id: 'request-1',
      ...this.period,
      createdAt: new Date().toISOString(),
      state: this.state,
      ...(this.state === 'ready'
        ? { expiresAt: new Date(Date.now() + 7 * DAY_MS).toISOString() }
        : {}),
    };
  }

  async serve(page: Page): Promise<void> {
    await stubApi(page, qaConfig.apiStubs);
    await page.route(ACTIVITY_URL, (route) =>
      route.fulfill({ json: { items: [stubEntry(1)], nextCursor: null } }),
    );
    await page.route(REQUESTS_URL, (route) => {
      if (route.request().method() === 'POST') {
        this.period = route.request().postDataJSON() as typeof this.period;
        this.state = 'queued';
        return route.fulfill({ status: CREATED, json: this.request() });
      }
      return route.fulfill({ json: { items: this.state === undefined ? [] : [this.request()] } });
    });
    await page.route(RESULT_URL, (route) =>
      this.state === 'ready'
        ? route.fulfill({
            json: {
              items: [stubEntry(3000, { target: { kind: 'item', label: 'Archived plan' } })],
              nextCursor: null,
            },
          })
        : route.fulfill({ status: NOT_FOUND, json: { code: 'not_found' } }),
    );
  }
}

const archive = (page: Page) => page.getByRole('region', { name: 'Older entries' });

async function ask(page: Page): Promise<void> {
  await page.getByLabel('First day').fill('2026-01-01');
  await page.getByLabel('Last day').fill('2026-01-31');
  await archive(page).getByRole('button', { name: 'Ask for the entries' }).click();
  await expect(archive(page).getByText(/^The entries are being prepared/u)).toBeVisible();
}

/** The browser says that the tab is back in front, as after a switch between tabs. */
const returnTo = (page: Page): Promise<void> =>
  page.evaluate(() => {
    document.dispatchEvent(new Event('visibilitychange'));
  });

async function openReadyResult(page: Page, server: ArchiveServer): Promise<void> {
  await server.serve(page);
  await openRoute(page, PATH, true);
  await ask(page);
  server.become('ready');
  await returnTo(page);
  await archive(page)
    .getByRole('button', { name: /^Show the entries/u })
    .click();
  await expect(archive(page).getByText(/Archived plan/u)).toBeVisible();
}

test.describe('archived activity', () => {
  test.skip(!ACTIVITY_PAGE.archive, 'The page offers no archived activity.');

  test('a queued request is still there after a reload', async ({ page }) => {
    const server = new ArchiveServer();
    await server.serve(page);
    await openRoute(page, PATH, true);
    await ask(page);
    await page.reload();
    await expect(archive(page).getByText('January 1, 2026 to January 31, 2026')).toBeVisible();
    await expect(archive(page).getByText(/^The entries are being prepared/u)).toBeVisible();
  });

  test('a second tab shows the request of the first and both show the result', async ({
    context,
    page,
  }) => {
    const server = new ArchiveServer();
    const second = await context.newPage();
    for (const tab of [page, second]) {
      await server.serve(tab);
      await openRoute(tab, PATH, true);
      await expect(archive(tab)).toBeVisible();
    }
    await ask(page);
    await returnTo(second);
    await expect(archive(second).getByText(/^The entries are being prepared/u)).toBeVisible();
    server.become('ready');
    for (const tab of [page, second]) {
      await returnTo(tab);
      await expect(archive(tab).getByText(/^Ready until/u)).toBeVisible();
    }
  });

  test('an open result that expires leaves the page and the browser', async ({ page }) => {
    const server = new ArchiveServer();
    await openReadyResult(page, server);
    expect(await everythingStored(page)).not.toContain('Archived plan');
    server.become('expired');
    await returnTo(page);
    await expect(archive(page).getByText(/^The result is deleted/u)).toBeVisible();
    await expect(archive(page).getByText(/Archived plan/u)).toHaveCount(0);
  });

  test('the next account sees nothing of the one before', async ({ page }) => {
    const server = new ArchiveServer();
    await openReadyResult(page, server);
    server.become(undefined);
    await page.goto('/');
    await page.goto(PATH);
    await expect(archive(page)).toBeVisible();
    await expect(archive(page).getByText(/Archived plan|Ready until/u)).toHaveCount(0);
    await expect(page.getByLabel('First day')).not.toHaveValue('2026-01-01');
  });

  test('the archive fits a narrow page with large text', async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 360, height: 740 });
    const server = new ArchiveServer();
    await openReadyResult(page, server);
    await expectNoAxeViolations(page, testInfo, 'archived activity');
    await page.evaluate(() => {
      document.documentElement.style.fontSize = '200%';
    });
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
    );
    expect(overflow).toBeLessThanOrEqual(0);
    await expect(archive(page).getByRole('button', { name: /^Hide the entries/u })).toBeVisible();
  });
});
