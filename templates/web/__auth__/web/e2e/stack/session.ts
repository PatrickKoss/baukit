import { expect, type Locator, type Page } from '@playwright/test';
import {
  createKeycloakTestUser,
  signInWithKeycloak,
  type KeycloakTestUser,
} from '@baukit/auth-node/keycloak-testing';
import { expectNoStoredToken, recordIssuedTokens } from '@baukit/auth-node/session-testing';

import { PRODUCT_NAME } from '../../src/product';
import { stack } from './keycloak';

export const apiUrl = process.env['E2E_API_URL'] ?? 'http://localhost:{{ context.api_host_port }}';
export const refreshUrl = `${apiUrl}/auth/session/refresh`;
/** The localStorage key under which the app remembers who signed in. It holds no token. */
export const accountHintKey = `${PRODUCT_NAME}:{% if context.auth_oidc %}oidc{% else %}local-oidc{% endif %}:account`;

export function signedIn(page: Page, user: KeycloakTestUser): Locator {
  return page.getByText(`Signed in as ${user.subject}`);
}

export function signInButton(page: Page): Locator {
  return page.getByRole('button', { name: /^Sign in with / });
}

/** Signs a new Keycloak user in through the UI and returns them. Fails when the browser stores a token. */
export async function signInNewUser(page: Page): Promise<KeycloakTestUser> {
  const issuedTokens = recordIssuedTokens(page.context(), apiUrl);
  const user = await createKeycloakTestUser(stack);
  await page.goto('/');
  await signInButton(page).click();
  await signInWithKeycloak(page, user, stack);
  await expect(signedIn(page, user)).toBeVisible();
  await expectNoStoredToken(page, await issuedTokens());
  return user;
}

/** True once another tab holds the refresh lock and this one waits for it. */
export function waitsForRefreshLock(page: Page): Promise<boolean> {
  return page.evaluate(async () => {
    const state = await navigator.locks.query();
    return (state.pending ?? []).some((lock) => lock.name?.endsWith(':refresh') === true);
  });
}
