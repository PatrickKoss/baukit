import { isRecord, isString } from '@baukit/type-guards';
import { expect } from '@playwright/test';

import { apiUrl } from './session';
import { test } from './signed-in';

const ACCEPTED = 202;
const NOT_FOUND = 404;

test('a token that asks first deletes an item only after the user approved it', async ({
  page,
  request,
}) => {
  await page.goto('/settings/permissions');
  await page.getByRole('button', { name: 'New token' }).click();
  const dialog = page.getByRole('dialog', { name: 'Create an API token' });
  await dialog.getByLabel('Token name').fill('Cleaner');
  await dialog.getByRole('checkbox', { name: 'Create and change items' }).check();
  await dialog.getByRole('checkbox', { name: 'Delete items', exact: true }).check();
  const asks = dialog.getByRole('checkbox', { name: 'Ask me first: Delete items' });
  await expect(asks).not.toBeChecked();
  await asks.check();
  await dialog.getByRole('button', { name: 'Create token' }).click();
  await expect(page.getByRole('heading', { name: 'Your new token Cleaner' })).toBeVisible();
  await expect(page.getByText('Asks you first: Delete items')).toBeVisible();
  const headers = { Authorization: `Bearer ${await page.locator('code').innerText()}` };

  const created = await request.post(`${apiUrl}/items`, { headers, data: { name: 'Old notes' } });
  const item: unknown = await created.json();
  if (!isRecord(item) || !isString(item['id'])) throw new Error('the item response has no id');
  const url = `${apiUrl}/items/${item['id']}`;
  expect((await request.delete(url, { headers })).status()).toBe(ACCEPTED);
  expect((await request.get(url, { headers })).ok()).toBe(true);

  await page.reload();
  await page.getByRole('button', { name: 'Approve: Delete an item, "Old notes"' }).click();
  const question = page.getByRole('dialog', { name: 'Approve this?' });
  await question.getByRole('button', { name: 'Approve' }).click();
  await expect(question).toHaveCount(0);
  await expect
    .poll(async () => (await request.get(url, { headers })).status())
    .toBe(NOT_FOUND);
});
