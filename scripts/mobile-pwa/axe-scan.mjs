import { createRequire } from 'node:module';
import { join } from 'node:path';

import { axeProblems, WCAG_AA_TAGS } from './axe-findings.mjs';
import { PHONE, visitPages } from './tap-areas.mjs';

/** Each scheme with the focus color that the theme of the app writes to the root element. */
const SCHEMES = { dark: '#ffffff', light: '#111111' };

/** The narrow layout with the bar, and a window wide enough for the rail. */
const LAYOUTS = { bar: PHONE, rail: { width: 1280, height: 800 } };

function readAxe() {
  const packageFile = join(
    import.meta.dirname,
    '../../typescript/packages/navigation/package.json',
  );
  return createRequire(packageFile)('axe-core').source;
}

/** Changes the scheme of the device, and fails when the open page does not follow. */
async function showScheme(page, scheme) {
  await page.emulateMedia({ colorScheme: scheme });
  await page.waitForFunction(
    (color) => document.documentElement.style.getPropertyValue('--app-focus-color') === color,
    SCHEMES[scheme],
  );
}

/** Changes the size of the window. Resolves whether the open page has a navigation, once it has the new layout. */
async function showLayout(page, layout) {
  await page.setViewportSize(LAYOUTS[layout]);
  await page.waitForFunction(
    (wanted) =>
      [...document.querySelectorAll('[data-layout]')].every(
        (element) => element.dataset.layout === wanted,
      ),
    layout,
  );
  return (await page.locator('[data-layout]').count()) > 0;
}

async function scan(page, source) {
  await page.evaluate(source);
  return page.evaluate(
    (tags) => globalThis.axe.run(document, { runOnly: { type: 'tag', values: tags } }),
    WCAG_AA_TAGS,
  );
}

/** Scans every page of the app in both layouts, dark and light, for WCAG A and AA problems. */
export async function axeScan(tools) {
  const source = readAxe();
  const problems = [];
  const pagesWithNavigation = { bar: 0, rail: 0 };
  await visitPages(tools, async (page, { name }) => {
    for (const layout of Object.keys(LAYOUTS)) {
      if (await showLayout(page, layout)) pagesWithNavigation[layout] += 1;
      for (const scheme of Object.keys(SCHEMES)) {
        await showScheme(page, scheme);
        const found = axeProblems(await scan(page, source));
        problems.push(...found.map((problem) => `${name} (${layout}, ${scheme}): ${problem}`));
      }
    }
    await showLayout(page, 'bar');
  });
  tools.step('read the findings of axe');
  for (const [layout, count] of Object.entries(pagesWithNavigation)) {
    if (count === 0) problems.push(`no page showed the navigation as a ${layout}`);
  }
  if (problems.length > 0) throw new Error(`Accessibility:\n${problems.join('\n')}`);
}
