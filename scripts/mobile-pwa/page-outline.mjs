/** The headings that a screen reader finds, such as `h2 Entries`, in the order of the page. */
function readOutline(page, within = 'body') {
  return page
    .locator(within)
    .getByRole('heading')
    .evaluateAll((headings) =>
      headings.map((heading) => `${heading.tagName.toLowerCase()} ${heading.textContent.trim()}`),
    );
}

/** The app moves the focus to the title for up to 1.5 seconds after a page opens. */
const FOCUS_TIMEOUT_MS = 5_000;

/** Checks that the `h1` of a page with `focusesTitle` has the focus after a link opened the page. */
export async function titleFocusProblems(page, { name, focusesTitle = false }) {
  if (!focusesTitle) return [];
  try {
    await page.waitForFunction(() => document.activeElement?.tagName === 'H1', undefined, {
      timeout: FOCUS_TIMEOUT_MS,
    });
    return [];
  } catch (error) {
    if (error.name !== 'TimeoutError') throw error;
    const focused = await page.evaluate(() => document.activeElement?.tagName.toLowerCase());
    return [`${name}: the focus is on ${focused}, not on the h1`];
  }
}

/**
 * Compares the headings of a page with its `outline`, if it has one, and checks that a screen reader finds the
 * open dialog once and by its name.
 */
export async function outlineProblems(page, { name, within, outline, dialog }) {
  const problems = [];
  const found = await readOutline(page, within);
  if (outline !== undefined && found.join('\n') !== outline.join('\n')) {
    problems.push(`${name}: headings are ${JSON.stringify(found)}`);
  }
  const dialogs = await page.getByRole('dialog').count();
  const named =
    dialog === undefined
      ? 0
      : await page.getByRole('dialog', { name: dialog, exact: true }).count();
  const expected = dialog === undefined ? 0 : 1;
  if (dialogs !== expected || named !== expected) {
    problems.push(`${name}: ${dialogs} dialogs, ${named} of them named "${dialog}"`);
  }
  return problems;
}
