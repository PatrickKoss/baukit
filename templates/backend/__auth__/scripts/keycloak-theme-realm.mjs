import assert from 'node:assert/strict';

import { formalGermanTexts, unknownTextKeys } from './keycloak-theme-product.mjs';

const OLDER_KEYCLOAK = '26.7.5';
const REDIRECT_WITHOUT_WEB_APP = 'http://localhost:5173/*';

export function requiredEnvironment(name) {
  const value = process.env[name];
  if (!value) throw new Error(`${name} is required`);
  return value;
}

export const baseUrl = requiredEnvironment('KEYCLOAK_BASE_URL').replace(/\/$/u, '');
export const realmName = requiredEnvironment('KEYCLOAK_REALM');
export const clientId = requiredEnvironment('KEYCLOAK_CLIENT_ID');
const adminUsername = requiredEnvironment('KEYCLOAK_ADMIN_USERNAME');
const adminPassword = requiredEnvironment('KEYCLOAK_ADMIN_PASSWORD');

export async function adminRequest(path, options = {}) {
  const response = await fetch(`${baseUrl}${path}`, {
    ...options,
    headers: {
      authorization: `Bearer ${adminRequest.token}`,
      'content-type': 'application/json',
      ...options.headers,
    },
  });
  if (!response.ok) throw new Error(`Keycloak Admin API ${options.method ?? 'GET'} ${path} failed`);
  if (response.status === 201 || response.status === 204) return null;
  return response.json();
}

adminRequest.token = '';

export async function authenticateAdministrator() {
  const body = new URLSearchParams({
    client_id: 'admin-cli',
    grant_type: 'password',
    username: adminUsername,
    password: adminPassword,
  });
  const response = await fetch(`${baseUrl}/realms/master/protocol/openid-connect/token`, {
    method: 'POST',
    body,
  });
  if (!response.ok) throw new Error('Keycloak administrator authentication failed');
  adminRequest.token = (await response.json()).access_token;
}

export async function realm() {
  return adminRequest(`/admin/realms/${encodeURIComponent(realmName)}`);
}

async function findWebClient() {
  const [client] = await adminRequest(
    `/admin/realms/${encodeURIComponent(realmName)}/clients?clientId=${encodeURIComponent(clientId)}`,
  );
  return client;
}

/** The realm's web client, or a new one in the throwaway realm of a product without a web app. */
export async function webClient() {
  const client = await findWebClient();
  if (client) return client;
  await adminRequest(`/admin/realms/${encodeURIComponent(realmName)}/clients`, {
    method: 'POST',
    body: JSON.stringify({
      clientId,
      publicClient: true,
      standardFlowEnabled: true,
      redirectUris: [REDIRECT_WITHOUT_WEB_APP],
    }),
  });
  return findWebClient();
}

export async function updateRealm(changes) {
  const current = await realm();
  await adminRequest(`/admin/realms/${encodeURIComponent(realmName)}`, {
    method: 'PUT',
    body: JSON.stringify({ ...current, ...changes }),
  });
}

/** Every text of a theme with the texts of its parents, without the realm's own texts. */
async function themeTexts(type, theme, locale) {
  const query = new URLSearchParams({ theme, source: 'true' });
  const response = await fetch(
    `${baseUrl}/resources/${encodeURIComponent(realmName)}/${type}/${locale}?${query}`,
  );
  if (!response.ok) {
    throw new Error(`Keycloak has no ${locale} texts of the ${type} theme ${theme}`);
  }
  const texts = await response.json();
  return Object.fromEntries(
    texts.filter(({ source }) => source === 'THEME').map(({ key, value }) => [key, value]),
  );
}

/** Fails when `theme` keeps a formal German text of `keycloaksTheme` or sets a text it lacks. */
export async function assertInformalGerman(type, theme, keycloaksTheme) {
  const ours = await themeTexts(type, theme, 'de');
  const keycloaks = await themeTexts(type, keycloaksTheme, 'de');
  assert.notDeepEqual(formalGermanTexts(keycloaks), []);
  assert.deepEqual(formalGermanTexts(ours), []);
  if (process.env.KEYCLOAK_VERSION !== OLDER_KEYCLOAK) {
    assert.deepEqual(unknownTextKeys(ours, keycloaks), []);
  }
}

export async function unlockTestUser() {
  await adminRequest(
    `/admin/realms/${encodeURIComponent(realmName)}/attack-detection/brute-force/users`,
    { method: 'DELETE' },
  );
}

export async function createBrowserFlow(name, requirement, providers) {
  const alias = `baukit-${name}-${Date.now()}`;
  const response = await adminRequest(
    `/admin/realms/${encodeURIComponent(realmName)}/authentication/flows`,
    {
      method: 'POST',
      body: JSON.stringify({
        alias,
        providerId: 'basic-flow',
        topLevel: true,
        builtIn: false,
      }),
    },
  );
  assert.equal(response, null);
  const flows = await adminRequest(
    `/admin/realms/${encodeURIComponent(realmName)}/authentication/flows`,
  );
  const flow = flows.find((candidate) => candidate.alias === alias);
  assert.ok(flow);
  for (const [index, provider] of providers.entries()) {
    const priority = (index + 1) * 10;
    await adminRequest(
      `/admin/realms/${encodeURIComponent(realmName)}/authentication/flows/${encodeURIComponent(alias)}/executions/execution`,
      {
        method: 'POST',
        body: JSON.stringify({ provider, requirement, priority }),
      },
    );
    const executions = await adminRequest(
      `/admin/realms/${encodeURIComponent(realmName)}/authentication/flows/${encodeURIComponent(alias)}/executions`,
    );
    const execution = executions.find((candidate) => candidate.providerId === provider);
    assert.ok(execution);
    if (execution.requirement !== requirement) {
      await adminRequest(
        `/admin/realms/${encodeURIComponent(realmName)}/authentication/flows/${encodeURIComponent(alias)}/executions`,
        {
          method: 'PUT',
          body: JSON.stringify({
            id: execution.id,
            requirement,
            priority,
          }),
        },
      );
    }
  }
  return flow;
}

export async function withBrowserFlow(flow, originalBrowserFlow, use) {
  try {
    await updateRealm({ browserFlow: flow.alias });
    await use();
  } finally {
    await updateRealm({ browserFlow: originalBrowserFlow });
    await adminRequest(
      `/admin/realms/${encodeURIComponent(realmName)}/authentication/flows/${encodeURIComponent(flow.id)}`,
      { method: 'DELETE' },
    );
  }
}
