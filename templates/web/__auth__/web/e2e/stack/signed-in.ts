import type { KeycloakTestUser } from '@baukit/auth-node/keycloak-testing';
import { savedSession } from '@baukit/auth-node/session-testing';
import { test as base, type BrowserContext } from '@playwright/test';

import { accountHintKey, signInNewUser } from './session';

/** `test` for specs whose `page` starts signed in as `user`, who is new for each test. */
export const test = base.extend<{ user: KeycloakTestUser }>({
  user: [
    async ({ page }, use) => {
      await use(await signInNewUser(page));
    },
    { auto: true },
  ],
});

interface SavedSignIn {
  readonly user: KeycloakTestUser;
  readonly state: Awaited<ReturnType<BrowserContext['storageState']>>;
}

/**
 * `test` for specs that open their first page themselves. `page` starts blank in a browser that holds
 * only the cookies and the account hint of `user`, who is new for each test.
 */
export const savedSessionTest = base.extend<{ savedSignIn: SavedSignIn; user: KeycloakTestUser }>({
  savedSignIn: async ({ baseURL, browser }, use) => {
    const context = await browser.newContext(baseURL === undefined ? {} : { baseURL });
    const user = await signInNewUser(await context.newPage());
    const state = savedSession(await context.storageState(), accountHintKey);
    await context.close();
    await use({ user, state });
  },
  storageState: ({ savedSignIn }, use) => use(savedSignIn.state),
  user: ({ savedSignIn }, use) => use(savedSignIn.user),
});
