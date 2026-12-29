import { expect, test } from '@playwright/test';

import { STATIC_ROUTES } from '../../src/routes';
import { qaConfig } from '../qa.config';
import { collectPageErrors } from './console-warnings';
import { expectNoAxeViolations, loadingText, openRoute, stubApi } from './qa';

for (const path of STATIC_ROUTES) {
  test(`${path} opens without errors or axe violations`, async ({ page }, testInfo) => {
    const errors = collectPageErrors(page);
    await stubApi(page, qaConfig.apiStubs);
    await openRoute(page, path, qaConfig.authentication !== undefined);
    await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
    await expect(page.getByText(loadingText(), { exact: false })).toHaveCount(0);
    await expectNoAxeViolations(page, testInfo, path);
    expect(errors).toEqual([]);
  });
}
