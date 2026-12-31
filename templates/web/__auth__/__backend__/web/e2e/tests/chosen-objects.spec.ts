import { expect, test, type Locator, type Page } from '@playwright/test';

import { qaConfig } from '../qa.config';
import { ACTIVE_AGENT, AGENT_GRANTS_URL } from '../qa-permissions';
import { expectNoAxeViolations, openRoute, stubApi } from './qa';
import { everythingStored } from './stored';

const PATH = '/settings/permissions';
const OBJECTS = Array.from({ length: 60 }, (_, at) => ({
  id: `7a1f0c52-3c64-4b6b-9d0e-${String(at).padStart(12, '0')}`,
  name: `Recipe ${String(at + 1)}`,
}));
const PAGE_SIZE = 50;
const DIALOG_MARGIN = 64;

type Resources = Readonly<Record<string, readonly string[]>> | null;
interface Change {
  readonly permissions: readonly string[];
  readonly resources?: Resources;
}

/** Stands in for an API whose item permissions can be limited, and keeps the choice of the assistant. */
async function answerWithChoice(page: Page): Promise<Change[]> {
  const changes: Change[] = [];
  let resources: Resources = null;
  let permissions: readonly string[] = ['items:read'];
  const agent = () => ({ ...ACTIVE_AGENT, permissions, resources });
  await page.route('*://*/permissions', (route) =>
    route.fulfill({
      json: {
        version: 1,
        permissions: [
          { scope: 'items:read', action: 'read', onByDefault: true, within: 'item' },
          { scope: 'items:delete', action: 'delete', onByDefault: false },
        ],
      },
    }),
  );
  await page.route(AGENT_GRANTS_URL, (route) => route.fulfill({ json: [agent()] }));
  await page.route(`${AGENT_GRANTS_URL}/*`, async (route) => {
    const change = route.request().postDataJSON() as Change;
    changes.push(change);
    permissions = change.permissions;
    if (change.resources !== undefined) resources = change.resources;
    await route.fulfill({ json: agent() });
  });
  await page.route('*://*/selectable/item*', (route) => {
    const query = new URL(route.request().url()).searchParams;
    const ids = query.get('ids')?.split(',');
    const found = OBJECTS.filter(
      ({ id, name }) => (ids?.includes(id) ?? true) && name.includes(query.get('search') ?? ''),
    );
    const start = Number(query.get('cursor') ?? 0);
    const end = start + PAGE_SIZE;
    const nextCursor = end < found.length ? String(end) : null;
    return route.fulfill({ json: { items: found.slice(start, end), nextCursor } });
  });
  return changes;
}

/** Makes the window as high as the dialog, because axe measures no text that is scrolled away. */
async function showWhole(page: Page, dialog: Locator): Promise<void> {
  const width = await page.evaluate(() => window.innerWidth);
  const height = await dialog.evaluate((element) => element.scrollHeight);
  await page.setViewportSize({ width, height: height + DIALOG_MARGIN });
  await expect
    .poll(() => dialog.evaluate((element) => element.scrollHeight - element.clientHeight))
    .toBe(0);
}

test.describe('chosen objects', () => {
  test.beforeEach(async ({ page }) => {
    await stubApi(page, qaConfig.apiStubs);
  });

  test('an assistant is limited with the keyboard, stays limited and is opened again', async ({
    page,
  }, testInfo) => {
    const changes = await answerWithChoice(page);
    await openRoute(page, PATH, true);
    const agents = page.getByRole('region', { name: 'Connected assistants' });
    const form = page.getByRole('dialog', { name: 'Change Owner assistant' });
    const open = () => page.getByRole('button', { name: 'Change: Owner assistant' }).click();
    const save = () => form.getByRole('button', { name: 'Save' }).click();

    await open();
    await form.getByRole('radio', { name: 'All items' }).focus();
    await page.keyboard.press('ArrowDown');
    await expect(form.getByRole('radio', { name: 'Only chosen items' })).toBeChecked();
    await save();
    await expect(form.getByRole('searchbox', { name: 'Search your items' })).toBeFocused();
    await expect(form.getByText(/^Choose at least one item/u)).toBeVisible();
    expect(changes).toEqual([]);

    await page.keyboard.type('Recipe 60');
    const last = form.getByRole('checkbox', { name: 'Recipe 60' });
    await expect(last).toBeVisible();
    await page.keyboard.press('Enter');
    await expect(form).toBeVisible();
    await last.focus();
    await page.keyboard.press('Space');
    await form.getByRole('searchbox').fill('');
    await form.getByRole('button', { name: 'Show more' }).click();
    await expect(form.getByRole('checkbox', { name: 'Recipe 51' })).toBeFocused();
    await form.getByRole('checkbox', { name: 'Recipe 1', exact: true }).check();
    await expect(form.getByText('2 chosen items')).toBeVisible();
    await showWhole(page, form);
    await expectNoAxeViolations(page, testInfo, 'chosen items');
    await save();
    await expect(agents.getByText('2 chosen items')).toBeVisible();

    await page.reload();
    await expect(agents.getByText('2 chosen items')).toBeVisible();
    await open();
    await form.getByRole('button', { name: 'Remove: Recipe 60' }).click();
    await expect(form.getByText('1 chosen item')).toBeFocused();
    await save();
    await expect(agents.getByText('1 chosen item')).toBeVisible();
    expect(await everythingStored(page)).not.toContain('Recipe');

    await open();
    await form.getByRole('radio', { name: 'All items' }).check();
    await save();
    await expect(agents.getByText(/chosen item/u)).toHaveCount(0);
    const [first, second] = [OBJECTS[0]?.id, OBJECTS[59]?.id];
    expect(changes.map(({ resources }) => resources)).toEqual([
      { item: [second, first] },
      { item: [first] },
      null,
    ]);
  });

  test('the form says that everything opens when the last permission of a choice goes', async ({
    page,
  }) => {
    const changes = await answerWithChoice(page);
    await openRoute(page, PATH, true);
    const agents = page.getByRole('region', { name: 'Connected assistants' });
    const form = page.getByRole('dialog', { name: 'Change Owner assistant' });
    const open = () => page.getByRole('button', { name: 'Change: Owner assistant' }).click();
    const save = () => form.getByRole('button', { name: 'Save' }).click();
    const opened = form.getByText(/The remaining permissions then cover everything\.$/u);

    await open();
    await form.getByRole('radio', { name: 'Only chosen items' }).check();
    await form.getByRole('checkbox', { name: 'Recipe 1', exact: true }).check();
    await save();
    await expect(agents.getByText('1 chosen item')).toBeVisible();

    await open();
    await form.getByRole('checkbox', { name: /^Delete items/u }).check();
    await expect(opened).toHaveCount(0);
    await form.getByRole('checkbox', { name: 'See your items' }).uncheck();
    await expect(opened).toBeVisible();
    await save();
    await expect(agents.getByText(/chosen item/u)).toHaveCount(0);
    expect(changes).toHaveLength(2);
    expect(changes[1]).toMatchObject({ permissions: ['items:delete'], resources: null });
  });

  test('the choice fits a narrow window with the largest text', async ({ page }) => {
    await answerWithChoice(page);
    await page.setViewportSize({ width: 320, height: 640 });
    await openRoute(page, PATH, true);
    await page.evaluate(() => {
      document.documentElement.style.fontSize = '200%';
    });
    await page.getByRole('button', { name: 'Change: Owner assistant' }).click();
    const form = page.getByRole('dialog', { name: 'Change Owner assistant' });
    await form.getByRole('radio', { name: 'Only chosen items' }).check();
    await form.getByRole('checkbox', { name: 'Recipe 1', exact: true }).check();
    await expect(form.getByRole('button', { name: 'Remove: Recipe 1' })).toBeVisible();
    const overflow = await form.evaluate((element) => element.scrollWidth - element.clientWidth);
    expect(overflow).toBeLessThanOrEqual(0);
  });
});
