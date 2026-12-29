import { expect, type Locator, type Page } from '@playwright/test';

import { apiUrl } from './session';
import { test } from './signed-in';

const CREATED = 201;

function entry(page: Page, what: string): Locator {
  return page
    .getByRole('region', { name: 'Entries' })
    .getByRole('listitem')
    .filter({ hasText: what });
}

test('the activity names a new API token and what it did', async ({ page, request }) => {
  await page.goto('/settings/permissions');
  await page.getByRole('button', { name: 'New token' }).click();
  const dialog = page.getByRole('dialog', { name: 'Create an API token' });
  await dialog.getByLabel('Token name').fill('Backup');
  await dialog.getByLabel('Create and change items').check();
  await dialog.getByRole('button', { name: 'Create token' }).click();
  await expect(page.getByRole('heading', { name: 'Your new token Backup' })).toBeVisible();
  const token = await page.locator('code').innerText();

  const created = await request.post(`${apiUrl}/items`, {
    headers: { Authorization: `Bearer ${token}` },
    data: { name: 'Written by the token' },
  });
  expect(created.status()).toBe(CREATED);

  await page.goto('/settings/activity');
  await expect(entry(page, 'API token created, "Backup".')).toContainText('by you.');
  await expect(entry(page, 'Item created, "Written by the token".')).toContainText(
    'by you with the API token Backup.',
  );
});

test('the activity of a new account is empty', async ({ page }) => {
  await page.goto('/settings/activity');
  const entries = page.getByRole('region', { name: 'Entries' });
  await expect(
    entries.getByText('Nothing here yet. Changes appear here from now on.'),
  ).toBeVisible();
  await expect(entries.getByRole('listitem')).toHaveCount(0);
});
