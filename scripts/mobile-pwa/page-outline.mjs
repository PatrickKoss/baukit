/** The headings that a screen reader finds, such as `h2 Entries`, in the order of the page. */
function readOutline(page, within = 'body') {
  return page
    .locator(within)
    .getByRole('heading')
    .evaluateAll((headings) =>
      headings.map((heading) => `${heading.tagName.toLowerCase()} ${heading.textContent.trim()}`),
    );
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
