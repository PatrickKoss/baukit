import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

import { expect, test, type Locator, type Page } from '@playwright/test';

import { RUNTIME_DEFAULTS } from '../../csp/origins.ts';
import {
  readRuntimeValueSpecs,
  runtimeConfigBody,
  runtimeValues,
} from '../../csp/runtime-values.ts';
import { qaConfig, type QaScreenshot } from '../qa.config';
import { loadingText, openRoute, stubApi } from '../tests/qa';

const WEB_ROOT = fileURLToPath(new URL('../..', import.meta.url));
const APP_ORIGIN = 'http://localhost';
const NOW = new Date('2026-01-15T09:30:00Z');
const THEMES = ['light', 'dark'] as const;
const VIEWPORTS = {
  desktop: { width: 1440, height: 900 },
  mobile: { width: 390, height: 844 },
} as const;

/** Serves the built app without a server. Unknown paths get `index.html`, as in the image. */
async function serveApp(page: Page): Promise<void> {
  const specs = await readRuntimeValueSpecs(WEB_ROOT);
  const runtimeConfig = runtimeConfigBody(specs, runtimeValues(specs, {}, RUNTIME_DEFAULTS));
  await page.route(`${APP_ORIGIN}/**`, async (route) => {
    const { pathname } = new URL(route.request().url());
    if (pathname === '/runtime-config.json') return route.fulfill({ json: runtimeConfig });
    const file = `${WEB_ROOT}dist${pathname}`;
    const isFile = !pathname.endsWith('/') && existsSync(file);
    return route.fulfill({ path: isFile ? file : `${WEB_ROOT}dist/index.html` });
  });
}

async function openScreen(page: Page, screen: QaScreenshot, theme: string): Promise<void> {
  await page.clock.setFixedTime(NOW);
  await serveApp(page);
  await stubApi(page, qaConfig.apiStubs);
  await stubApi(page, screen.apiStubs ?? []);
  await openRoute(page, `${APP_ORIGIN}${screen.path}`, screen.authenticated);
  await page.evaluate((value) => {
    document.documentElement.dataset['theme'] = value;
  }, theme);
  const loading = page.getByText(loadingText(), { exact: false });
  if (screen.open !== undefined) {
    const opener = page.getByRole('button', { name: screen.open });
    await expect(opener).toBeVisible();
    await expect(loading).toHaveCount(0);
    await opener.click();
  }
  await expect(page.getByText(screen.ready)).toBeVisible();
  await expect(loading).toHaveCount(0);
  await page.evaluate(() => document.fonts.ready);
}

/** Puts the component alone on gray, so that its corners show and nothing behind it does. */
async function isolate(page: Page, selector: string): Promise<Locator> {
  const component = page.locator(selector);
  await component.evaluate((element) => {
    document.documentElement.style.background = 'gray';
    document.body.style.visibility = 'hidden';
    if (element instanceof HTMLElement) element.style.visibility = 'visible';
  });
  return component;
}

for (const theme of THEMES) {
  test.describe(theme, () => {
    test.use({ colorScheme: theme });

    for (const screen of qaConfig.screenshots ?? []) {
      test.describe(() => {
        test.use({ viewport: VIEWPORTS[screen.viewport ?? 'desktop'] });

        test(`${screen.name} looks the same`, async ({ page }) => {
          await openScreen(page, screen, theme);
          const name = `${screen.name}-${theme}.png`;
          if (screen.component === undefined) {
            await expect(page).toHaveScreenshot(name, { fullPage: true });
          } else {
            await expect(await isolate(page, screen.component)).toHaveScreenshot(name);
          }
        });
      });
    }
  });
}
