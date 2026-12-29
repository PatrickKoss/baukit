import { expect, test, type Page } from '@playwright/test';

import { qaConfig } from '../qa.config';
import { ACTIVE_AGENT, ACTIVE_TOKEN, AGENT_GRANTS_URL, API_TOKENS_URL } from '../qa-permissions';
import { expectNoAxeViolations, openRoute, stubApi } from './qa';
import { everythingStored } from './stored';

const PATH = '/settings/permissions';
const SECRET = 'pat_test-secret-that-shows-once';

async function answerNewToken(page: Page): Promise<void> {
  await page.route(API_TOKENS_URL, async (route) => {
    if (route.request().method() !== 'POST') return route.fallback();
    return route.fulfill({
      status: 201,
      contentType: 'application/json',
      body: JSON.stringify({ ...ACTIVE_TOKEN, name: 'Backup', token: SECRET }),
    });
  });
}

/** Keeps the daily limit of the assistant like the API: a missing field stays, `null` removes it. */
async function keepLimits(page: Page): Promise<unknown[]> {
  const changes: unknown[] = [];
  let limit: number | null = null;
  const agent = () =>
    limit === null ? ACTIVE_AGENT : { ...ACTIVE_AGENT, writeLimitPerDay: limit };
  await page.route(AGENT_GRANTS_URL, (route) => route.fulfill({ json: [agent()] }));
  await page.route(`${AGENT_GRANTS_URL}/*`, async (route) => {
    const change = route.request().postDataJSON() as { readonly writeLimitPerDay?: number | null };
    changes.push(change.writeLimitPerDay);
    if (change.writeLimitPerDay !== undefined) limit = change.writeLimitPerDay;
    await route.fulfill({ json: agent() });
  });
  return changes;
}

test.describe('permissions page', () => {
  test.beforeEach(async ({ page }) => {
    await stubApi(page, qaConfig.apiStubs);
  });

  test('a new token shows once and is stored nowhere', async ({ page }, testInfo) => {
    await answerNewToken(page);
    await openRoute(page, PATH, true);
    await page.getByRole('button', { name: 'New token' }).click();
    const dialog = page.getByRole('dialog', { name: 'Create an API token' });
    await dialog.getByLabel('Token name').fill('Backup');
    await dialog.getByRole('button', { name: 'Create token' }).click();

    await expect(page.getByRole('heading', { name: 'Your new token Backup' })).toBeFocused();
    await expect(page.getByText(SECRET)).toBeVisible();
    await expectNoAxeViolations(page, testInfo, 'new token');
    expect(await everythingStored(page)).not.toContain(SECRET);

    await page.goto('/');
    await page.goBack();
    await expect(page.getByRole('heading', { name: 'API tokens', exact: true })).toBeVisible();
    await expect(page.getByText(SECRET)).toHaveCount(0);
  });

  test('a daily limit is set, stays after a reload, changes and goes', async ({
    page,
  }, testInfo) => {
    const changes = await keepLimits(page);
    await openRoute(page, PATH, true);
    const agents = page.getByRole('region', { name: 'Connected assistants' });
    await expect(agents.getByText('Changes per day: no limit')).toBeVisible();

    for (const [text, shown] of [
      ['20', 'Changes per day: at most 20'],
      ['30', 'Changes per day: at most 30'],
      ['', 'Changes per day: no limit'],
    ] as const) {
      await page.getByRole('button', { name: 'Change: Owner assistant' }).click();
      const form = page.getByRole('dialog', { name: 'Change Owner assistant' });
      const field = form.getByLabel('Most changes per day');
      await field.fill('0');
      await form.getByRole('button', { name: 'Save' }).click();
      await expect(field).toBeFocused();
      await expect(form.getByText(/^Enter a whole number from 1/u)).toBeVisible();
      await expectNoAxeViolations(page, testInfo, `limit ${text}`);
      await field.fill(text);
      await form.getByRole('button', { name: 'Save' }).click();
      await expect(agents.getByText(shown)).toBeVisible();
      await page.reload();
      await expect(agents.getByText(shown)).toBeVisible();
    }
    expect(changes).toEqual([20, 30, null]);
  });

  test('the forms have no axe violation and keep the page behind them', async ({
    page,
  }, testInfo) => {
    await openRoute(page, PATH, true);
    for (const [button, dialog] of [
      ['Change: Owner assistant', 'Change Owner assistant'],
      ['New token', 'Create an API token'],
    ] as const) {
      await page.getByRole('button', { name: button }).click();
      const form = page.getByRole('dialog', { name: dialog });
      await form.getByRole('checkbox', { name: 'Delete items', exact: true }).check();
      const asks = form.getByRole('checkbox', { name: 'Ask me first: Delete items' });
      await expect(asks).toBeChecked({ checked: button !== 'New token' });
      await expect(form.getByText(/hard to undo/u)).toBeVisible();
      await expectNoAxeViolations(page, testInfo, dialog);
      await form.getByRole('button', { name: 'Cancel' }).click();
      await expect(page.getByRole('button', { name: button })).toBeFocused();
    }
  });

  test('the choice to be asked first fits a narrow window with the largest text', async ({
    page,
  }) => {
    await page.setViewportSize({ width: 320, height: 640 });
    await openRoute(page, PATH, true);
    await page.evaluate(() => {
      document.documentElement.style.fontSize = '200%';
    });
    await page.getByRole('button', { name: 'Change: Owner assistant' }).click();
    const form = page.getByRole('dialog', { name: 'Change Owner assistant' });
    await form.getByRole('checkbox', { name: 'Delete items', exact: true }).check();
    const group = form.getByRole('group', { name: 'Ask me first' });
    await expect(group).toBeVisible();
    const overflow = await group.evaluate((element) => element.scrollWidth - element.clientWidth);
    expect(overflow).toBeLessThanOrEqual(0);
  });
});
