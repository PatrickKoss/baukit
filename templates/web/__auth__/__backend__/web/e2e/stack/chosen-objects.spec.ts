{% if context.auth_oidc %}import { createKeycloakTestClient } from '@baukit/auth-node/keycloak-testing';
{% endif %}import { isRecord, isString } from '@baukit/type-guards';
import { expect, type APIRequestContext, type Locator, type Page } from '@playwright/test';

{% if context.auth_oidc %}import { ASSISTANT, connectAssistant } from './assistant';
import { stack } from './keycloak';
{% endif %}import { apiUrl } from './session';
import { test } from './signed-in';

const OK = 200;
const CREATED = 201;
const FORBIDDEN = 403;
const NOT_FOUND = 404;

interface Answer {
  readonly status: number;
  readonly body: unknown;
}

type Send = (method: string, path: string, data?: unknown) => Promise<Answer>;

/** Sends requests to the API with one access token. */
function caller(request: APIRequestContext, token: string): Send {
  return async (method, path, data) => {
    const response = await request.fetch(`${apiUrl}${path}`, {
      method,
      headers: { Authorization: `Bearer ${token}` },
      ...(data === undefined ? {} : { data }),
    });
    const text = await response.text();
    const body: unknown = text === '' ? undefined : JSON.parse(text);
    return { status: response.status(), body };
  };
}

/** Creates an API token on the page. `limit` changes the form before it is sent. */
async function createToken(
  page: Page,
  name: string,
  limit: (form: Locator) => Promise<void>,
): Promise<string> {
  await page.goto('/settings/permissions');
  await page.getByRole('button', { name: 'New token' }).click();
  const form = page.getByRole('dialog', { name: 'Create an API token' });
  await form.getByLabel('Token name').fill(name);
  await allowEverything(form);
  await limit(form);
  await form.getByRole('button', { name: 'Create token' }).click();
  await expect(page.getByRole('heading', { name: `Your new token ${name}` })).toBeVisible();
  return page.locator('code').innerText();
}

async function allowEverything(form: Locator): Promise<void> {
  await form.getByRole('checkbox', { name: 'See your items' }).check();
  await form.getByRole('checkbox', { name: 'Create and change items' }).check();
  await form.getByRole('checkbox', { name: /^Delete items/u }).check();
}

async function chooseItem(form: Locator, name: string): Promise<void> {
  await form.getByRole('radio', { name: 'Only chosen items' }).check();
  await form.getByRole('searchbox', { name: 'Search your items' }).fill(name);
  await form.getByRole('checkbox', { name, exact: true }).check();
  await expect(form.getByText('1 chosen item')).toBeVisible();
}

async function createItem(send: Send, name: string): Promise<string> {
  const { status, body } = await send('POST', '/items', { name });
  expect(status).toBe(CREATED);
  if (!isRecord(body) || !isString(body['id'])) throw new Error('The new item has no id.');
  return body['id'];
}

async function expectOnly(send: Send, chosen: string, other: string): Promise<void> {
  const list = await send('GET', '/items');
  expect(list.status).toBe(OK);
  expect(list.body).toEqual([expect.objectContaining({ id: chosen })]);

  const change = { name: 'Changed' };
  expect((await send('GET', `/items/${chosen}`)).status).toBe(OK);
  expect((await send('PUT', `/items/${chosen}`, change)).status).toBe(OK);
  expect((await send('GET', `/items/${other}`)).status).toBe(NOT_FOUND);
  expect((await send('PUT', `/items/${other}`, change)).status).toBe(NOT_FOUND);
  expect((await send('DELETE', `/items/${other}`)).status).toBe(NOT_FOUND);

  for (const refused of [
    await send('POST', '/items', { name: 'New' }),
    await send('GET', '/sync/items'),
  ]) {
    expect(refused.status).toBe(FORBIDDEN);
    expect(refused.body).toMatchObject({ error: { code: 'selection_unsupported' } });
  }
}

test('an API token that is limited to one item reaches no other', async ({ page, request }) => {
  const owner = caller(request, await createToken(page, 'Everything', () => Promise.resolve()));
  const chosen = await createItem(owner, 'Shopping list');
  const other = await createItem(owner, 'Diary');

  const limited = await createToken(page, 'Shopping', (form) => chooseItem(form, 'Shopping list'));
  await expectOnly(caller(request, limited), chosen, other);
  expect((await owner('GET', `/items/${other}`)).status).toBe(OK);
});
{% if context.auth_oidc %}
test('an assistant that is limited to one item reaches no other until it may again', async ({
  page,
  request,
  user,
}) => {
  const owner = caller(request, await createToken(page, 'Everything', () => Promise.resolve()));
  const chosen = await createItem(owner, 'Shopping list');
  const other = await createItem(owner, 'Diary');
  await createKeycloakTestClient(stack, ASSISTANT);
  const assistant = caller(request, await connectAssistant(page.context(), user));
  expect((await assistant('GET', `/items/${other}`)).status).toBe(OK);

  await page.goto('/settings/permissions');
  const agents = page.getByRole('region', { name: 'Connected assistants' });
  const form = page.getByRole('dialog', { name: `Change ${ASSISTANT.clientId}` });
  const open = () => agents.getByRole('button', { name: `Change: ${ASSISTANT.clientId}` }).click();
  await open();
  await allowEverything(form);
  await chooseItem(form, 'Shopping list');
  await form.getByRole('button', { name: 'Save' }).click();
  await expect(agents.getByText('1 chosen item')).toBeVisible();
  await expectOnly(assistant, chosen, other);

  await open();
  await form.getByRole('radio', { name: 'All items' }).check();
  await form.getByRole('button', { name: 'Save' }).click();
  await expect(agents.getByText(/chosen item/u)).toHaveCount(0);
  expect((await assistant('GET', `/items/${other}`)).status).toBe(OK);
});
{% endif %}