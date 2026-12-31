import { expectReadyLocalData, openSignIn, signIn, STEP_TIMEOUT_MS } from './pages.mjs';
import { outlineProblems, titleFocusProblems } from './page-outline.mjs';
import { FIRST, json } from './server.mjs';
import { tapAreaProblems } from './tap-geometry.mjs';

/** The narrowest phone, with the text size a reader can ask for at most (WCAG 1.4.4). */
export const PHONE = { width: 320, height: 568 };
const LARGEST_TEXT = 2;

const CONTROLS =
  'a[href], button, input, select, textarea, ' +
  '[role=button], [role=link], [role=checkbox], [role=radio], [role=switch], [role=tab], [role=menuitem]';
/** The bar sizes its own labels to the width, so `@baukit/navigation` tests it with large text. */
const FIXED_TEXT = '[data-testid=primary-navigation]';
const DIALOG = '[data-testid=dialog]';

const CREATED = { createdAt: '2026-12-01T10:00:00Z', expiresAt: '2100-01-01T10:00:00Z' };
const TOKEN = {
  id: 'token-1',
  name: 'Backup',
  displayPrefix: 'pat_4fQ2',
  permissions: ['items:read'],
  active: true,
  ...CREATED,
};
const GRANT = {
  id: 'grant-1',
  clientId: 'https://assistant.example/client.json',
  label: 'Helper',
  permissions: ['items:read'],
  writeLimitPerDay: 20,
  spendLimitPerDay: 50,
  active: true,
  ...CREATED,
};
const REVOKED_GRANT = {
  ...GRANT,
  id: 'grant-2',
  label: 'Former helper',
  active: false,
  revokedAt: '2026-12-10T10:00:00Z',
};
const PERMISSIONS = [
  { scope: 'items:read', action: 'read', onByDefault: true },
  { scope: 'items:write', action: 'write', onByDefault: false },
];
const QUESTION = {
  id: 'action-1',
  kind: 'item.delete',
  permissions: ['items:delete'],
  via: 'oauth_client',
  viaId: GRANT.id,
  state: 'pending',
  createdAt: '2026-12-20T10:00:00Z',
  expiresAt: '2100-01-01T10:00:00Z',
  target: { id: 'item-1', name: 'Old notes' },
};
const ACTIVITY = {
  id: 'entry-1',
  action: 'item.created',
  outcome: 'succeeded',
  actor: { kind: 'self' },
  via: { kind: 'api_token', id: TOKEN.id, label: TOKEN.name, active: true },
  count: 1,
};

function accountAnswers() {
  return new Map([
    ['/permissions', json({ version: 1, permissions: PERMISSIONS })],
    ['/api-tokens', json([TOKEN])],
    ['/agent-grants', json([GRANT, REVOKED_GRANT])],
    ['/pending-actions', json([QUESTION])],
    [
      '/me/activity',
      json({ items: [{ ...ACTIVITY, occurredAt: new Date().toISOString() }], nextCursor: null }),
    ],
  ]);
}

const heading = (name) => (page) => page.getByRole('heading', { name, exact: true }).waitFor();

async function openConnections(page) {
  await page.getByTestId(`question-${QUESTION.id}`).waitFor();
  await page.getByTestId(`credential-${TOKEN.id}`).waitFor();
  await page.getByTestId(`credential-${REVOKED_GRANT.id}`).waitFor();
}

async function openActivity(page) {
  await page.getByTestId(`activity-${ACTIVITY.id}`).waitFor();
}

/** React Native presses a control in a browser with Enter only, unless the app adds Space. */
async function pressKeys(page, role, name) {
  const control = page.getByRole(role, { name, exact: true });
  let checked = await control.isChecked();
  for (const key of ['Space', 'Enter']) {
    await control.press(key);
    checked = !checked;
    await page
      .getByRole(role, { name, exact: true, checked })
      .waitFor({ timeout: STEP_TIMEOUT_MS });
  }
}

/** The page of add-switch-page.mjs. A click on the label and one on the switch each toggle once. */
async function openSwitches(page) {
  const row = page.getByRole('switch', { name: 'Summary', exact: true });
  const state = async (checked) =>
    page
      .getByRole('switch', { name: 'Summary', exact: true, checked })
      .waitFor({ timeout: STEP_TIMEOUT_MS });
  await state(false);
  await row.getByText('Summary', { exact: true }).click();
  await state(true);
  const { width, height } = await row.boundingBox();
  await row.click({ position: { x: width - 10, y: height / 2 } });
  await state(false);
  await pressKeys(page, 'switch', 'Summary');
}

/** The start page shows the name of the product as its title. */
const START_OUTLINE = ['h1 mobile-pwa-auth-fixture'];
const ACTIVITY_OUTLINE = ['h1 Activity', 'h2 Filters', 'h2 Entries', 'h3 Today'];

const PAGES = [
  {
    name: 'start page',
    focusesTitle: true,
    outline: START_OUTLINE,
    path: '/',
    async open(page) {
      await page.getByText(FIRST.item, { exact: true }).waitFor();
      await expectReadyLocalData(page);
    },
  },
  {
    name: 'items',
    outline: START_OUTLINE,
    path: '/workspace/items',
    open: (page) => page.getByText(FIRST.item, { exact: true }).waitFor(),
  },
  {
    name: 'privacy',
    outline: ['h1 Analytics privacy'],
    path: '/workspace/privacy',
    open: heading('Analytics privacy'),
  },
  { name: 'profile', outline: ['h1 Profile'], path: '/profile', open: heading('Profile') },
  {
    name: 'settings',
    outline: [
      'h1 App settings',
      'h2 Appearance',
      'h2 Language and region',
      'h2 Connections and access',
      'h2 Privacy',
      'h2 About and legal',
    ],
    path: '/settings',
    open: (page) => page.getByTestId('settings-about').waitFor(),
  },
  {
    name: 'connections',
    focusesTitle: true,
    outline: [
      'h1 Assistants and API tokens',
      'h2 Questions for you',
      'h3 Delete an item',
      'h2 Connected assistants',
      `h3 ${GRANT.label}`,
      `h3 ${REVOKED_GRANT.label}`,
      'h2 API tokens',
      `h3 ${TOKEN.name}`,
    ],
    path: '/settings/permissions',
    open: openConnections,
  },
  {
    name: 'dialog of one connection',
    outline: [`h2 Change ${GRANT.label}`, 'h3 Read', 'h3 Create and change', 'h3 Limits per day'],
    dialog: `Change ${GRANT.label}`,
    path: '/settings/permissions',
    within: DIALOG,
    async open(page) {
      await openConnections(page);
      await page
        .getByTestId(`credential-${GRANT.id}`)
        .getByRole('button', { name: `Change: ${GRANT.label}` })
        .click();
      await page.locator(DIALOG).waitFor();
      await pressKeys(page, 'checkbox', 'Create and change items');
    },
  },
  {
    name: 'activity',
    focusesTitle: true,
    outline: ACTIVITY_OUTLINE,
    path: '/settings/activity',
    open: openActivity,
  },
  {
    name: 'activity with filters',
    outline: ACTIVITY_OUTLINE,
    path: '/settings/activity',
    async open(page) {
      await openActivity(page);
      await page.getByRole('button', { name: 'Show filters' }).click();
      await page.getByRole('button', { name: 'Hide filters' }).waitFor();
    },
  },
  {
    name: 'account deletion',
    outline: ['h1 Delete profile'],
    path: '/delete-profile',
    open: (page) => page.getByRole('button', { name: 'Continue to confirmation' }).waitFor(),
  },
  { name: 'switches', outline: ['h1 Switches'], path: '/switches', open: openSwitches },
];

/** The controls that a person can see or scroll to, and the areas that clip them. */
function readControls(page, within = 'body') {
  return page.locator(within).evaluate((root, selector) => {
    const ROLES = { A: 'link', BUTTON: 'button', INPUT: 'textbox', TEXTAREA: 'textbox' };
    const clipElements = [];
    const boxOf = (element) => {
      const { left, top, right, bottom } = element.getBoundingClientRect();
      return { left, top, right, bottom };
    };
    const clipsOf = (element) => {
      const found = [];
      for (let area = element.parentElement; area !== null; area = area.parentElement) {
        const { overflowX, overflowY } = getComputedStyle(area);
        if (overflowX === 'visible' && overflowY === 'visible') continue;
        if (!clipElements.includes(area)) clipElements.push(area);
        found.push(clipElements.indexOf(area));
      }
      return found;
    };
    const isShown = (element) => {
      const { width, height } = element.getBoundingClientRect();
      return (
        width > 0 &&
        height > 0 &&
        element.checkVisibility({ visibilityProperty: true }) &&
        element.closest('[aria-hidden=true], [inert]') === null
      );
    };
    const controls = [...root.querySelectorAll(selector)].filter(isShown).map((element) => {
      const text = element.textContent.trim();
      const textAround = element.parentElement.textContent.trim();
      return {
        role: element.getAttribute('role') ?? ROLES[element.tagName] ?? element.tagName,
        name: element.getAttribute('aria-label') ?? (text === '' ? element.id : text),
        display: getComputedStyle(element).display,
        hasTextBeside: textAround.length > text.length,
        box: boxOf(element),
        clips: clipsOf(element),
      };
    });
    return { controls, clips: clipElements.map(boxOf) };
  }, CONTROLS);
}

/** Enlarges every text as the font size of the phone does. Browsers have no setting for it. */
function enlargeText(page, scale) {
  return page.evaluate(
    async ([factor, fixed]) => {
      const hasText = (element) =>
        element.matches('input, textarea') ||
        [...element.childNodes].some(
          (node) => node.nodeType === Node.TEXT_NODE && node.data.trim() !== '',
        );
      const sizes = [...document.body.querySelectorAll('*')]
        .filter((element) => hasText(element) && element.closest(fixed) === null)
        .map((element) => {
          const { fontSize, lineHeight } = getComputedStyle(element);
          return { element, fontSize: parseFloat(fontSize), lineHeight: parseFloat(lineHeight) };
        });
      for (const { element, fontSize, lineHeight } of sizes) {
        element.style.setProperty('font-size', `${fontSize * factor}px`, 'important');
        if (Number.isNaN(lineHeight)) continue;
        element.style.setProperty('line-height', `${lineHeight * factor}px`, 'important');
      }
      await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
    },
    [scale, FIXED_TEXT],
  );
}

async function problemsOf(page, { name, within }) {
  const measure = async (text) => {
    const found = await readControls(page, within);
    const where = `${name} (${PHONE.width} x ${PHONE.height}, text x${text})`;
    if (found.controls.length === 0) return [`${where}: no control found`];
    return tapAreaProblems(found).map((problem) => `${where}: ${problem}`);
  };
  const normal = await measure(1);
  await enlargeText(page, LARGEST_TEXT);
  return [...normal, ...(await measure(LARGEST_TEXT))];
}

/** Opens the sign-in page and then, signed in, every page of the app. Calls `visit` with each one. */
export async function visitPages({ context, server, origin, step }, visit) {
  server.answers = accountAnswers();
  step('visit the sign-in page');
  const page = await openSignIn(context, origin);
  await page.setViewportSize(PHONE);
  await visit(page, { name: 'sign-in' });

  step('sign in');
  await page.reload();
  await signIn(page, FIRST);
  await PAGES[0].open(page);
  for (const entry of PAGES) {
    step(`visit ${entry.name}`);
    await page.goto(`${origin}${entry.path}`);
    await entry.open(page);
    await visit(page, entry);
  }
}

/**
 * Measures every control of the app: large enough for a finger, and none on top of another. On the way
 * it compares the headings, the dialog and the first focus of each page with what a screen reader should find.
 */
export async function tapAreas(tools) {
  const problems = [];
  await visitPages(tools, async (page, entry) => {
    problems.push(
      ...(await titleFocusProblems(page, entry)),
      ...(await outlineProblems(page, entry)),
      ...(await problemsOf(page, entry)),
    );
  });
  tools.step('compare the tap areas');
  if (problems.length > 0) throw new Error(`Tap areas:\n${problems.join('\n')}`);
}
