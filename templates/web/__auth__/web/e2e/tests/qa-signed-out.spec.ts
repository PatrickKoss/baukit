import { expect, test } from '@playwright/test';

import { qaConfig } from '../qa.config';
import { loadingText, openRoute, stubApi } from './qa';

test.describe('signed-out deep link', () => {
  for (const { name, path } of qaConfig.routeStates.filter(
    (state) => state.authenticated === true,
  )) {
    test(`${name} offers sign-in instead of loading forever`, async ({ page }) => {
      await stubApi(page, qaConfig.apiStubs);
      await openRoute(page, path);

      await expect(page.getByRole('button', { name: /^Sign in with / })).toBeVisible();
      await expect(page.getByText(loadingText(), { exact: false })).toHaveCount(0);
    });
  }
});
