{% if context.auth_oidc %}import { createHash, randomBytes } from 'node:crypto';

import {
  signInWithKeycloak,
  type KeycloakTestClient,
  type KeycloakTestUser,
} from '@baukit/auth-node/keycloak-testing';
import { isRecord, isString } from '@baukit/type-guards';
import type { BrowserContext } from '@playwright/test';

import { PRODUCT_NAME } from '../../src/product';
import { stack } from './keycloak';

const VERIFIER_BYTES = 32;

/** An assistant that signs people in. `auth.authorized_parties` in `config/local.toml` lists it. */
export const ASSISTANT: KeycloakTestClient = {
  clientId: `${PRODUCT_NAME}-local`,
  redirectUri: 'http://localhost:18888/callback',
  audience: `${PRODUCT_NAME}-backend`,
  scopes: ['items:read', 'items:write', 'items:delete'],
};

/**
 * Connects the assistant to the account of `user` and returns its access token. The person signs in
 * again, because Keycloak keeps no browser session for an app that asks for `offline_access`.
 * Nothing listens on the redirect URI, so the code comes from the request to it.
 */
export async function connectAssistant(
  context: BrowserContext,
  user: KeycloakTestUser,
): Promise<string> {
  const { clientId, redirectUri } = ASSISTANT;
  const endpoint = `${stack.url}/realms/${stack.realm}/protocol/openid-connect`;
  const verifier = randomBytes(VERIFIER_BYTES).toString('base64url');
  const question = new URLSearchParams({
    client_id: clientId,
    redirect_uri: redirectUri,
    response_type: 'code',
    scope: 'openid',
    code_challenge: createHash('sha256').update(verifier).digest('base64url'),
    code_challenge_method: 'S256',
  });
  const tab = await context.newPage();
  await tab.goto(`${endpoint}/auth?${question.toString()}`);
  const [answer] = await Promise.all([
    tab.waitForRequest((request) => request.url().startsWith(redirectUri)),
    signInWithKeycloak(tab, user, stack),
  ]);
  await tab.close();
  const { searchParams } = new URL(answer.url());
  const code = searchParams.get('code');
  if (code === null) {
    throw new Error(`Keycloak refused the sign-in: ${String(searchParams.get('error'))}.`);
  }
  const redeemed = await context.request.post(`${endpoint}/token`, {
    form: {
      grant_type: 'authorization_code',
      client_id: clientId,
      redirect_uri: redirectUri,
      code,
      code_verifier: verifier,
    },
  });
  const tokens: unknown = await redeemed.json();
  if (!isRecord(tokens) || !isString(tokens['access_token'])) {
    throw new Error(`Keycloak issued no access token, HTTP ${String(redeemed.status())}.`);
  }
  return tokens['access_token'];
}
{% endif %}