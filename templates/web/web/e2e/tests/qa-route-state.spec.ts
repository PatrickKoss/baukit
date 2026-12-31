import { expect, test } from '@playwright/test';

import { stubMatchesMethod } from '../explore/stubs';
import { qaConfig } from '../qa.config';
import { loadingText, openRoute, stubApi } from './qa';

const RUNTIME_CONFIG_PATH = '/runtime-config.json';

/**
 * A deep link that cannot resolve must land in a contextual state with a way
 * out. Rendering nothing, a bare error, or a loading spinner that never settles
 * are all failures.
 */
test.describe('route state', () => {
  test.beforeEach(async ({ page }) => {
    await stubApi(page, qaConfig.apiStubs);
  });

  for (const routeState of qaConfig.routeStates) {
    test(`${routeState.name} renders a contextual state with a recovery action`, async ({
      page,
    }) => {
      await stubApi(page, routeState.apiStubs ?? []);
      await openRoute(page, routeState.path, routeState.authenticated);

      const heading = page.getByRole('heading', { name: routeState.heading });
      await expect(heading).toBeVisible();
      const recovery = page.getByRole(routeState.recoveryRole ?? 'button', {
        name: routeState.recovery,
      });
      await expect(recovery).toBeVisible();
      await expect(page.getByText(loadingText(), { exact: false })).toHaveCount(0);
    });
  }

  for (const route of qaConfig.routes.filter(({ loadsNothing }) => loadsNothing !== undefined)) {
    test(`${route.name} shows its settled state without waiting for the API`, async ({ page }) => {
      await page.route('**/*', async (call) => {
        const request = call.request();
        const startsTheApp = new URL(request.url()).pathname === RUNTIME_CONFIG_PATH;
        if (!startsTheApp && ['fetch', 'xhr'].includes(request.resourceType())) return;
        await call.fallback();
      });
      await openRoute(page, route.path, route.authenticated);
      await expect(page.getByRole('heading', { name: route.heading, level: 1 })).toBeVisible();
      await expect(page.getByText(loadingText(), { exact: false })).toHaveCount(0);
    });
  }

  for (const route of qaConfig.routes.filter(({ loadsNothing }) => loadsNothing === undefined)) {
    test(`${route.name} withholds its settled state until the first load resolves`, async ({
      page,
    }) => {
      let release!: () => void;
      const gate = new Promise<void>((resolve) => {
        release = resolve;
      });
      const delayedStubs = route.apiStubs ?? qaConfig.apiStubs;
      for (const stub of delayedStubs) {
        await page.unroute(stub.url);
      }
      for (const stub of delayedStubs) {
        await page.route(stub.url, async (routeCall) => {
          if (!stubMatchesMethod(stub, routeCall.request().method())) {
            await routeCall.fallback();
            return;
          }
          await gate;
          await routeCall.fulfill({
            status: stub.status,
            contentType: 'application/json',
            body: JSON.stringify(stub.body),
          });
        });
      }

      const navigation = openRoute(page, route.path, route.authenticated);
      await expect(page.getByRole('heading', { name: route.heading, level: 1 })).toBeVisible();
      await expect(page.getByText(loadingText(), { exact: false }).first()).toBeVisible();

      release();
      await navigation;
      await expect(page.getByText(loadingText(), { exact: false })).toHaveCount(0);
    });
  }
});
