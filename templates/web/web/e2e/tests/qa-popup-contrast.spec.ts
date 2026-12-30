import { expect, test, type Page } from '@playwright/test';

import { scanWithAxe } from './qa';

const LONG_TEXT = 'The page text goes on below the menu for several lines. '.repeat(4);
const LOW_CONTRAST = 'color: #bbbbbb';
const ON_GRADIENT = 'background-image: linear-gradient(#ffffff, #eeeeee)';
const MENU_BOX = 'position: absolute; top: 60px; left: 10px; width: 240px; height: 200px;';
const OPAQUE = 'background-color: #ffffff';

interface Parts {
  readonly page?: string;
  readonly item?: string;
  readonly box?: string;
  readonly role?: string;
}

async function showMenu(page: Page, { page: text = '', item = '', ...menu }: Parts): Promise<void> {
  const { box = OPAQUE, role = 'menu' } = menu;
  await page.setViewportSize({ width: 320, height: 568 });
  await page.setContent(`<!doctype html>
    <html lang="en">
      <meta name="viewport" content="width=device-width" />
      <title>Page with a menu</title>
      <style>
        body { margin: 0; color: #111111; background: #ffffff; font: 16px/24px sans-serif; }
        p { position: absolute; left: 20px; margin: 0; }
      </style>
      <main>
        <h1 style="margin: 0; font-size: 20px; line-height: 40px">Page</h1>
        ${text}
        <div role="presentation" id="box" style="${MENU_BOX} ${box}">
          <div role="${role}" aria-label="More">
            <div role="menuitem" tabindex="-1" id="item" style="${item}">Settings</div>
          </div>
        </div>
      </main>
    </html>`);
}

async function contrastFindings(page: Page): Promise<{ low: unknown[]; unmeasured: unknown[] }> {
  const { unmeasured, violations } = await scanWithAxe(page);
  const targets = (findings: typeof violations): unknown[] =>
    findings
      .filter(({ id }) => id === 'color-contrast')
      .flatMap(({ nodes }) => nodes.flatMap(({ target }) => target));
  return { low: targets(violations), unmeasured: targets(unmeasured) };
}

const COVERED = `<p id="text" style="top: 100px">Covered</p>
  <p id="wrapped" style="top: 130px; width: 200px">Covered text on two lines or more</p>`;

test('an open menu over page text passes and stays as it was', async ({ page }) => {
  await showMenu(page, { page: COVERED });
  await page.locator('#item').focus();
  expect(await contrastFindings(page)).toEqual({ low: [], unmeasured: [] });
  await expect(page.locator('#item')).toBeFocused();
  await expect(page.locator('#box')).toHaveCSS('opacity', '1');
});

test('text that a menu covers in part passes with enough contrast', async ({ page }) => {
  await showMenu(page, { page: `<p id="text" style="top: 220px">${LONG_TEXT}</p>` });
  expect(await contrastFindings(page)).toEqual({ low: [], unmeasured: [] });
});

for (const [name, style] of [
  ['low contrast', LOW_CONTRAST],
  ['a gradient', ON_GRADIENT],
] as const) {
  test(`text with ${name} that a menu covers in part fails`, async ({ page }) => {
    await showMenu(page, { page: `<p id="text" style="top: 220px; ${style}">${LONG_TEXT}</p>` });
    expect(await contrastFindings(page)).toEqual({ low: [], unmeasured: ['#text'] });
  });
}

test('low contrast that a menu covers fully fails as with the menu closed', async ({ page }) => {
  await showMenu(page, { page: `<p id="text" style="top: 100px; ${LOW_CONTRAST}">Covered</p>` });
  expect(await contrastFindings(page)).toEqual({ low: [], unmeasured: ['#text'] });
});

test('low contrast inside an open menu fails', async ({ page }) => {
  await showMenu(page, { page: COVERED, item: LOW_CONTRAST });
  expect(await contrastFindings(page)).toEqual({ low: ['#item'], unmeasured: [] });
});

test('a gradient inside an open menu fails', async ({ page }) => {
  await showMenu(page, { page: COVERED, item: ON_GRADIENT });
  expect(await contrastFindings(page)).toEqual({ low: [], unmeasured: ['#item'] });
});

test('low contrast beside an open menu fails', async ({ page }) => {
  await showMenu(page, {
    page: `${COVERED}<p id="beside" style="top: 300px; ${LOW_CONTRAST}">Beside</p>`,
  });
  expect(await contrastFindings(page)).toEqual({ low: ['#beside'], unmeasured: [] });
});

for (const state of ['open', 'closed'] as const) {
  test(`text over a gradient fails with the menu ${state}`, async ({ page }) => {
    await showMenu(page, {
      page: `${COVERED}<p id="beside" style="top: 300px; ${ON_GRADIENT}">Beside</p>`,
      box: state === 'open' ? OPAQUE : 'display: none',
    });
    expect(await contrastFindings(page)).toEqual({ low: [], unmeasured: ['#beside'] });
  });
}

for (const [name, menu] of [
  ['a translucent menu', { box: 'background-color: rgb(255 255 255 / 50%)' }],
  ['a box that is no popup', { role: 'group' }],
] as const) {
  test(`page text below ${name} fails`, async ({ page }) => {
    await showMenu(page, { page: '<p id="text" style="top: 100px">Covered</p>', ...menu });
    expect(await contrastFindings(page)).toEqual({ low: [], unmeasured: ['#text'] });
  });
}

test('text scrolled out of an open dialog is measured, and the dialog stays scrolled', async ({
  page,
}) => {
  await page.setViewportSize({ width: 320, height: 568 });
  await page.setContent(`<!doctype html>
    <html lang="en">
      <title>Page with a dialog</title>
      <main><h1>Page</h1></main>
      <div style="position: fixed; inset: 0; padding: 100px 16px; background: rgb(0 0 0 / 55%)">
        <section role="dialog" aria-modal="true" aria-label="Form" tabindex="0" id="dialog"
          style="height: 200px; overflow: auto; color: #111111; background: #ffffff">
          <p id="first">The first text</p>
          <p id="pale" style="${LOW_CONTRAST}">Pale text</p>
          <p style="margin-top: 600px">The last text</p>
        </section>
      </div>
    </html>`);
  const dialog = page.locator('#dialog');
  await dialog.evaluate((element) => {
    element.scrollTop = 400;
  });
  expect(await contrastFindings(page)).toEqual({ low: ['#pale'], unmeasured: [] });
  await expect(dialog).toHaveJSProperty('scrollTop', 400);
});
