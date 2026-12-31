import { expect, test, type Page } from '@playwright/test';

import { qaConfig } from '../qa.config';
import { loadingText, openRoute, stubApi } from './qa';

const PROBE_HASH = '#qa-link-probe';

declare global {
  interface Window {
    /** Set by the spec. A page load starts with a new `window`, so the mark is gone after one. */
    qaSameDocument?: boolean;
  }
}

const markDocument = (page: Page): Promise<void> =>
  page.evaluate(() => {
    window.qaSameDocument = true;
  });

async function expectSameDocument(page: Page, action: string): Promise<void> {
  const kept = await page.evaluate(() => window.qaSameDocument === true);
  expect(kept, `${action} loaded the whole document again`).toBe(true);
}

/** The `href` of every visible link that the app's router has to handle, in document order. */
async function internalLinks(page: Page): Promise<readonly string[]> {
  const hrefs = await page.locator('a[href]').evaluateAll((anchors) =>
    anchors
      .filter((anchor) => anchor instanceof HTMLAnchorElement)
      .filter((anchor) => {
        const url = new URL(anchor.href);
        return (
          url.origin === window.location.origin &&
          anchor.getAttribute('href')?.startsWith('#') === false &&
          !anchor.hasAttribute('download') &&
          ['', '_self'].includes(anchor.target) &&
          !/\.[a-z0-9]+$/iu.test(url.pathname) &&
          anchor.checkVisibility()
        );
      })
      .map((anchor) => anchor.getAttribute('href') ?? ''),
  );
  return [...new Set(hrefs)];
}

const pathOf = (page: Page, href: string): string => new URL(href, page.url()).pathname;

/** One link per pattern: a list with a link per row adds one entry, not one per row. */
function onePerPattern(hrefs: readonly string[]): readonly string[] {
  const patterns = new Map<string, string>();
  for (const href of hrefs) {
    const pattern = href.replace(/[0-9a-f]{8}-[0-9a-f-]{27}|\d+/giu, ':id');
    if (!patterns.has(pattern)) patterns.set(pattern, href);
  }
  return [...patterns.values()];
}

const linkTo = (page: Page, href: string) =>
  page
    .locator(`a[href=${JSON.stringify(href)}]`)
    .filter({ visible: true })
    .first();

/** Clicks the link and waits for the new address, whether the router or the browser set it. */
async function follow(page: Page, href: string): Promise<void> {
  await page.evaluate((hash) => {
    window.history.replaceState(window.history.state, '', hash);
  }, PROBE_HASH);
  await linkTo(page, href).click();
  await expect
    .poll(() => new URL(page.url()).hash, { message: `${href} never changed the address` })
    .not.toBe(PROBE_HASH);
}

test.describe('navigation', () => {
  test.beforeEach(async ({ page }) => {
    await stubApi(page, qaConfig.apiStubs);
  });

  for (const route of qaConfig.routes) {
    test(`${route.name} follows internal links without a page load`, async ({ page }) => {
      await stubApi(page, route.apiStubs ?? []);
      await openRoute(page, route.path, route.authenticated);
      const heading = page.getByRole('heading', { name: route.heading, level: 1 });
      await expect(heading).toBeVisible();
      await expect(page.getByText(loadingText(), { exact: false })).toHaveCount(0);

      const reloading = new Set(qaConfig.reloadingLinks?.map((exception) => exception.path));
      const links = onePerPattern(await internalLinks(page));
      test.slow(links.length > 5, 'every link needs its own load of the route');
      for (const href of links.filter((link) => !reloading.has(pathOf(page, link)))) {
        await test.step(href, async () => {
          await page.goto(route.path);
          await expect(linkTo(page, href)).toBeVisible();
          await markDocument(page);
          await follow(page, href);
          await expectSameDocument(page, `The link to ${href}`);
        });
      }
    });
  }

  for (const overlay of qaConfig.overlays) {
    test(`${overlay.name} closes when the route changes`, async ({ page }) => {
      await stubApi(page, overlay.apiStubs ?? []);
      await openRoute(page, overlay.path, overlay.authenticated);
      const trigger = page.getByRole('button', { name: overlay.trigger });
      await expect(trigger).toBeVisible();

      const here = new URL(page.url()).pathname;
      const reloading = new Set(qaConfig.reloadingLinks?.map((exception) => exception.path));
      const links = (await internalLinks(page)).filter(
        (link) => !reloading.has(pathOf(page, link)),
      );
      const [next] = [...links].sort(
        (left, right) => Number(pathOf(page, left) === here) - Number(pathOf(page, right) === here),
      );
      if (next === undefined) throw new Error(`${overlay.path} has no link to another route.`);

      await markDocument(page);
      await follow(page, next);
      await page.goBack();
      await trigger.click();
      const dialog = page.getByRole('dialog', { name: overlay.dialog });
      await expect(dialog).toBeVisible();
      await page.goForward();

      await expect(dialog, `The overlay stays open above ${next}`).toHaveCount(0);
      await expectSameDocument(page, 'The route change');
    });
  }
});
