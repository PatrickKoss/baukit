import { expect, test } from '@playwright/test';

import { STATIC_ROUTES } from '../../src/routes';
import { qaConfig } from '../qa.config';
import { collectPageErrors } from './console-warnings';
import { expectNoAxeViolations, openRoute, stubApi } from './qa';

const paths = new Set([...STATIC_ROUTES, ...qaConfig.routes.map((route) => route.path)]);

for (const path of paths) {
  test(`${path} opens without errors or axe violations`, async ({ page }, testInfo) => {
    const errors = collectPageErrors(page);
    await stubApi(page, qaConfig.apiStubs);
    await openRoute(page, path, qaConfig.authentication !== undefined);
    await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
    await expect(page.getByText('Loading', { exact: false })).toHaveCount(0);
    await expectNoAxeViolations(page, testInfo, path);
    expect(errors).toEqual([]);
  });
}
