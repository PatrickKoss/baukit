import type { KeycloakTestUser } from '@baukit/auth-node/keycloak-testing';
import { test as base } from '@playwright/test';

import { signInNewUser } from './session';

/** `test` for specs whose `page` starts signed in as `user`, who is new for each test. */
export const test = base.extend<{ user: KeycloakTestUser }>({
  user: [
    async ({ page }, use) => {
      await use(await signInNewUser(page));
    },
    { auto: true },
  ],
});
