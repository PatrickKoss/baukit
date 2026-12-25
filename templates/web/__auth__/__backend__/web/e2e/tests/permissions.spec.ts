import { expect, test, type Page } from '@playwright/test';

import { qaConfig } from '../qa.config';
import { ACTIVE_TOKEN, API_TOKENS_URL } from '../qa-permissions';
import { expectNoAxeViolations, openRoute, stubApi } from './qa';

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

const everythingStored = (page: Page): Promise<string> =>
  page.evaluate(async () => {
    const databases = await indexedDB.databases();
    const records = await Promise.all(
      databases.map(
        ({ name }) =>
          new Promise<unknown[]>((resolve, reject) => {
            const opening = indexedDB.open(name ?? '');
            opening.onerror = () => {
              reject(new Error('A database did not open.'));
            };
            opening.onsuccess = () => {
              const database = opening.result;
              const stores = [...database.objectStoreNames];
              if (stores.length === 0) {
                resolve([]);
                return;
              }
              const transaction = database.transaction(stores);
              const reads = stores.map((store) => transaction.objectStore(store).getAll());
              transaction.oncomplete = () => {
                database.close();
                resolve(reads.map((read) => read.result as unknown));
              };
            };
          }),
      ),
    );
    return JSON.stringify([
      Object.entries(localStorage),
      Object.entries(sessionStorage),
      records,
      window.history.state,
      window.location.href,
    ]);
  });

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
      await form.getByLabel('Delete items').check();
      await expect(form.getByText(/hard to undo/u)).toBeVisible();
      await expectNoAxeViolations(page, testInfo, dialog);
      await form.getByRole('button', { name: 'Cancel' }).click();
      await expect(page.getByRole('button', { name: button })).toBeFocused();
    }
  });
});
