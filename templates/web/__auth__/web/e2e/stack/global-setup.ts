import { chromium, type FullConfig } from '@playwright/test';
import { allowKeycloakWebOrigin } from '@baukit/auth-node/keycloak-testing';

import { stack } from './keycloak';
import { signInNewUser } from './session';

/** Fails the run before its first spec when a new user cannot sign in. */
export default async function globalSetup(config: FullConfig): Promise<void> {
  const baseURL = config.projects[0]?.use.baseURL;
  if (baseURL === undefined) {
    throw new Error('The stack config must set a baseURL.');
  }
  await allowKeycloakWebOrigin(stack, new URL(baseURL).origin);

  const browser = await chromium.launch();
  try {
    await signInNewUser(await browser.newPage({ baseURL }));
  } finally {
    await browser.close();
  }
}
