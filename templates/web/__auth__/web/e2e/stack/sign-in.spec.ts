import { expect, test } from '@playwright/test';
import { createKeycloakTestUser, signInWithKeycloak } from '@baukit/auth-node/keycloak-testing';
import { expectNoStoredToken, recordIssuedTokens } from '@baukit/auth-node/session-testing';

import { stack } from './keycloak';
import { apiUrl } from './session';

test('a new Keycloak user signs in and sees their subject', async ({ context, page }) => {
  const issuedTokens = recordIssuedTokens(context, apiUrl);
  const user = await createKeycloakTestUser(stack);

  await page.goto('/');
  await page.getByRole('button', { name: 'Sign in with local Keycloak' }).click();
  await signInWithKeycloak(page, user, stack);

  await expect(page.getByText(`Signed in as ${user.subject}`)).toBeVisible();
{% if not context.auth_oidc %}  await expect(page.getByText('Organization org_local')).toBeVisible();
{% endif %}  await expectNoStoredToken(page, await issuedTokens());
});
