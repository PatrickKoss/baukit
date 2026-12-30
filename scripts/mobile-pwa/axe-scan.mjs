import { createRequire } from 'node:module';
import { join } from 'node:path';

import { axeProblems, WCAG_AA_TAGS } from './axe-findings.mjs';
import { visitPages } from './tap-areas.mjs';

/** Each scheme with the focus color that the theme of the app writes to the root element. */
const SCHEMES = { dark: '#ffffff', light: '#111111' };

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

async function scan(page, source) {
  await page.evaluate(source);
  return page.evaluate(
    (tags) => globalThis.axe.run(document, { runOnly: { type: 'tag', values: tags } }),
    WCAG_AA_TAGS,
  );
}

/** Scans every page of the app in the dark and the light scheme for WCAG A and AA problems. */
export async function axeScan(tools) {
  const source = readAxe();
  const problems = [];
  await visitPages(tools, async (page, { name }) => {
    for (const scheme of Object.keys(SCHEMES)) {
      await showScheme(page, scheme);
      const found = axeProblems(await scan(page, source));
      problems.push(...found.map((problem) => `${name} (${scheme}): ${problem}`));
    }
  });
  tools.step('read the findings of axe');
  if (problems.length > 0) throw new Error(`Accessibility:\n${problems.join('\n')}`);
}
