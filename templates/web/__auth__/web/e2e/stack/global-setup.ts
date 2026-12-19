import { chromium, type FullConfig } from '@playwright/test';
import { allowKeycloakWebOrigin } from '@baukit/auth-node/keycloak-testing';

import { stack } from './keycloak';
import { recordIssuedTokens, signInNewUser, writeCookieOnlyStorageState } from './session';

export default async function globalSetup(config: FullConfig): Promise<void> {
  const baseURL = config.projects[0]?.use.baseURL;
  if (baseURL === undefined) {
    throw new Error('The stack config must set a baseURL.');
  }
  await allowKeycloakWebOrigin(stack, new URL(baseURL).origin);

  const browser = await chromium.launch();
  try {
    const context = await browser.newContext({ baseURL });
    try {
      const issuedTokens = recordIssuedTokens(context);
      const page = await context.newPage();
      await signInNewUser(page);
      const tokens = await issuedTokens();
      const state = await context.storageState();
      await writeCookieOnlyStorageState(state, tokens);
    } finally {
      await context.close();
    }
  } finally {
    await browser.close();
  }
}
