import { expect, test, type Page, type Request } from '@playwright/test';

import { ACTIVITY_PAGE } from '../../src/activity/options';
import { qaConfig } from '../qa.config';
import { ACTIVITY_URL, stubEntry } from '../qa-activity';
import { expectNoAxeViolations, openRoute, stubApi } from './qa';
import { everythingStored } from './stored';

const PATH = '/settings/activity';
const END_OF_LIST = ACTIVITY_PAGE.archive
  ? 'Older entries are archived. You can ask for them below.'
  : 'Entries are kept for 400 days.';
const FIRST_PAGE = [
  stubEntry(1, { target: { kind: 'item', label: 'Newest plan' } }),
  stubEntry(2, { action: 'item.deleted' }),
];
const SECOND_PAGE = [stubEntry(50, { target: { kind: 'item', label: 'Oldest plan' } })];

async function answerFeed(page: Page): Promise<readonly Request[]> {
  const requests: Request[] = [];
  await page.route(ACTIVITY_URL, async (route) => {
    const request = route.request();
    requests.push(request);
    const older = new URL(request.url()).searchParams.has('cursor');
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify(
        older
          ? { items: SECOND_PAGE, nextCursor: null }
          : { items: FIRST_PAGE, nextCursor: 'older' },
      ),
    });
  });
  return requests;
}

test.describe('activity page', () => {
  test.beforeEach(async ({ page }) => {
    await stubApi(page, qaConfig.apiStubs);
  });

  test('older entries follow the newer ones and get the focus', async ({ page }, testInfo) => {
    await answerFeed(page);
    await openRoute(page, PATH, true);
    await page.getByLabel('Period').selectOption('90');
    await expect(page.getByRole('region', { name: 'Entries' }).getByRole('listitem')).toHaveCount(
      2,
    );
    await page.getByRole('button', { name: 'More entries' }).click();
    const oldest = page.getByRole('listitem').filter({ hasText: 'Oldest plan' });
    await expect(oldest).toBeFocused();
    await expect(page.getByRole('region', { name: 'Entries' }).getByRole('listitem')).toHaveCount(
      3,
    );
    await expect(page.getByText(END_OF_LIST)).toBeVisible();
    await expectNoAxeViolations(page, testInfo, 'whole feed');
  });

  test('the typed text and the entries stay in the page', async ({ page }) => {
    const requests = await answerFeed(page);
    await openRoute(page, PATH, true);
    await page.getByLabel('Search').fill('eleted');
    await expect(page.getByText('Kind of action: Item deleted')).toBeVisible();
    await expect.poll(() => requests.at(-1)?.url()).toContain('action=item.deleted');
    expect(requests.map((request) => request.url()).join(' ')).not.toMatch(/eleted&.*eleted/u);

    const stored = await everythingStored(page);
    expect(stored).not.toContain('Newest plan');
    expect(stored).not.toContain('eleted');
    expect(new URL(page.url()).search).toBe('');
  });
});
