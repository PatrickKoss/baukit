import { expect, test } from '@playwright/test';

import { qaConfig } from '../qa.config';
import { openRoute, stubApi } from './qa';

test.describe('permission forms', () => {
  test.beforeEach(async ({ page }) => {
    await stubApi(page, qaConfig.apiStubs);
  });

  for (const [button, dialog] of [
    ['Change: Owner assistant', 'Change Owner assistant'],
    ['New token', 'Create an API token'],
  ] as const) {
    test(`"${dialog}" fits a narrow window with the largest text`, async ({ page }) => {
      await page.setViewportSize({ width: 320, height: 640 });
      await openRoute(page, '/settings/permissions', true);
      await page.evaluate(() => {
        document.documentElement.style.fontSize = '200%';
      });
      await page.getByRole('button', { name: button }).click();
      const form = page.getByRole('dialog', { name: dialog });
      await expect(form.getByRole('button', { name: 'Cancel' })).toBeVisible();
      const overflow = await form.evaluate((element) => element.scrollWidth - element.clientWidth);
      expect(overflow).toBeLessThanOrEqual(0);
    });
  }
});
